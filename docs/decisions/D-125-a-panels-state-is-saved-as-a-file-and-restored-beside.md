---
id: D-125
title: "A panel's state is saved as a file that never changes, and restored beside what is there"
date: "2026-12-26"
status: decided
story: "a2ui-saved-states epic-save-and-restore S1"
amends: []
---

# D-125: A panel's state is saved as a file that never changes, and restored beside what is there

An agent's panel lives in one store on one device, in one present state. It is lost when the person dismisses it, when its agent deletes it and
when a later panel needs its place. The owner asked for its state to be kept and to come back. Now Rust makes the text of one saved state,
says of such a text whether it may be drawn, and draws it again.

- **A file, and one for each state.** `*.panel.json` holds the panel's id, title, time, catalog, components and `/state`, in readable lines.
  It is a record of a moment, as a photo is, and never changes; so it is not a version of one file, which no link leads to and which cannot be
  removed and brought back. The state changes with every step of an agent and stays in the store on the device: nothing is written to a drive but at the person's
  save. What a server and another reader need of the format is in `syncular/README.md` (*A2UI*, *Saved states*) and its vectors.
- **A panel has an id of its own.** A title belongs to the agent and changes, and a surface's id may be used again after a delete. So each
  panel gets a random `panel_id` when it is created, and the panels of an older store when it is opened (schema v6). A restored copy keeps it, so it is not unique. It
  is neither in a definition nor in what is replicated. An older keeper refuses a store of schema v6, as it does every later one.
- **The store reaches no drive.** `a2ui.state_export` gives a text and the files module writes it, with its own rights, conflicts and undo.
  An agent gets the text with its panel's token, as it gets a snapshot; it holds no token, no action and nothing typed.
- **Checked as a drawing is.** A file is a text from outside, whoever saved it. It passes the checks of a drawn definition and of its state, whole
  or not at all. Too large, damaged and from a newer keeper are three answers. The digest inside shows a mistake and not a forger, for it has no key: anybody
  can compute one, so a wrong one is a notice and not a refusal.
- **Beside, and nobody listens.** A restored panel is a new one, with an id of keeper's own and in no slot. No agent has a token of it, so a click on it is
  refused rather than kept for nobody. It counts as an agent's work: it travels to another device only where an agent's panels may. In a full store
  it takes the place of a dismissed panel, and never of one that is open, however long that one has rested. Dismissing a panel no agent here can
  hear of, a restored one or one from another device, removes it at once, so that looking back fills no store.
- **The person's alone.** `a2ui.state_check` and `a2ui.surface_restore` are `decide`: to an agent's door they do not exist.
- **The file has tags of its own.** `tags` at the top level is the person's word on the file, for a drive's server keeps what is tagged `private` from every
  agent and a JSON file has no other place for a tag. Only `a2ui.state_export` from keeper's window writes them, a door refuses them. They are no part of the panel: neither a
  copy drawn from the file nor a kept state has any.
- **Or here, in its own place.** `a2ui.surface_restore` with `here` puts a state in the place of a panel of the same `panel_id`, and of no other. It
  is a new document, so that no change made of the present state, here or on another device, enters it. The present state is kept first, in the
  same commit, and that is the undo; where it cannot be kept, nothing takes its place. A kept state that is drawn here is kept no more, so undo pressed to and fro pushes
  out nothing; one that is drawn beside, to look at it, stays in the list. The panel keeps its token, its marks and its slot; a dismissed one comes back under its id while its row is
  there. A present panel from a newer keeper is not replaced, for nothing here could draw it again.
- **The agent hears of it before it goes on.** What it was about to send was thought for the other state. It finds `surface_restored` from keeper's
  chrome in the action log, and until it has read that, its patches, upserts and deletes are refused (`a2ui_restored_since`). The end of the
  log counts as well, for the event may have been trimmed: no agent is locked out for good. It hears in the same way of a newer document from another device, as a
  restore there makes. The poll stays a read. It writes nothing; how far
  the agent has read is remembered in memory, and its next change of the panel takes the stored mark away. After a restart it polls once more. The person
  is never refused.
- **keeper keeps the last state of a panel that goes**, in tables of their own on the device (schema v7): before an eviction, before what does not
  pass the check at start is let go, before a dismissal, a delete, another device's removal or newer document, before a restore here and its undo, and before the person replaces the components or the whole
  `/state`. Where an agent replaces them, or another device changes the panel, it is kept at most once an hour for each panel. The state is
  written in the transaction of the change that takes it away, and without the panel's history. `a2ui.kept_list` and `a2ui.kept_remove` are the
  person's alone; no agent is told that there is such a state, and nothing of one is handed to a replica, whatever is synced.
- **What the person dismisses, and what an agent deletes, leaves its last state too**, for thirty days, on this device alone; decided by the owner on
  2026-12-26. Before, both removed the definition and the state for good. The state joins what was kept of the panel before, and a dismissal removes none of that, neither
  here nor on another device; `a2ui.kept_remove` does, for one state or for all of a panel. A panel that another device removes, by a dismissal there or a
  delete, is kept here in the same way (`removed_elsewhere`). The panel itself goes as before: its agent finds `surface_dismissed` in the log, or has deleted it, and reads
  nothing of what is kept.
- **Bounds.** At most 20 panels, 10 states of each, 32 MB together, 30 days (`a2uiKept*` in `limits.json`), and at most 64 KiB of unsent typed text per panel (`a2uiTypedMaxBytes`).
  What the person saved (`saved`) and what keeper keeps by itself are two shelves: each has its own 20 panels and its own 10 states of a panel, so there neither pushes the other out. The 32 MB and the 30 days are common to both.
  One order holds for all three bounds, the first of these the last to go:
  1. what this commit leaves of a panel that goes, or that a person replaces: every reason but `replaced` and `changed_elsewhere`, whose panel is still there. So a dismissal, a delete, an eviction, another device's removal and a restore here always leave their state, with its typed text, unless one commit alone is past a bound;
  2. what the person saved;
  3. of the rest typed text before none, then the higher of four kinds, then the newer: what a person's act left (`restored_over`, `replaced_by_person`, `dismissed`); what was lost (`evicted`, `refused`, `replaced_elsewhere`, `removed_elsewhere`), for an agent can bring that about by drawing, here and on another device; what an agent deleted; what an agent or another device only changed;
  4. what cannot be read.

  So no call of an agent takes what the person saved but by the 32 MB. What an earlier act of the person's left without typed text gives way to states that hold some, also to those an agent's redraws leave, one an hour, of a panel the person is typing on.
  All of it is of the device and not of the account: with two people on one device, one's acts may take what the other saved, only the first is told, and each sees the other's saved states as their own, without the typed text. When a kept state holding typed text is dropped under a bound, `a2ui.kept_list` reports `typed_dropped` for that account so nothing typed vanishes silently.
- **A clock that jumps is not believed at once.** An age goes with the clock as long as that moves by no more than a day between two looks. A larger move is a jump. It counts when
  the clock has gone on from there for a day; the next jump confirms the time up to the one before and no more; and a clock that comes back is as if it had not been away. One before 2025 is never believed.
  Until then what would be too old is out of reach and not removed. What the store cannot tell from a device that was off is a clock that is ahead by one and then by another
  amount, or for more than a day: that time counts.
- **What cannot be read stops nothing.** A definition, a text, a snapshot or a delta that cannot be read takes its own panel out, and what lay there is kept byte by
  byte; `a2ui.state_check` answers the parts that can be read and names the ones that cannot. An action that cannot be read is passed over. What cannot be kept either, for it
  is larger than 32 MB or the disk is full, stays where it lies: it is not drawn, nobody writes over its id, and the next start tries again.
  `a2ui.kept_list` names it, with its size and why, and `a2ui.kept_remove` removes it at the person's word. No damage to the
  tables of kept states keeps the panels from opening.
- **Removed is off the disk.** SQLite overwrites what is deleted (`secure_delete`), but a cell that moved between pages before that may have left a piece where it was. So after
  `a2ui.kept_remove` the file is written anew (`VACUUM`) and its log is cut (`PRAGMA wal_checkpoint(TRUNCATE)`). When another SQLite reader holds the database open and prevents that rewrite from finishing right away, the durable wipe marker stays set, `a2ui.kept_remove` answers `erasure_pending: true`, and subsequent store operations (reopen, `a2ui.kept_list`, `a2ui.kept_remove`, and follow-up calls) retry until both `VACUUM` and WAL truncation succeed before clearing the marker. What goes otherwise leaves a stored sign that this is owed, and it is
  done when the store opens or at the next `a2ui.kept_remove` or `a2ui.kept_list`, never on an agent's call: for what only a bound or its age let go
  at most once a day, for it takes some 300 ms where 31 MB are kept. It is done once with the step to v7, for what was removed before.
  A panel that is still there may hold a removed value in its own history, until it goes.
- **Exact numbers.** `keeper-a2ui` asks for `serde_json`'s `float_roundtrip`: without it a number of 17 digits could come back changed in its last one.
  Loro, which holds a panel's state, turns it on already; it is asked for by name so that a saved state does not lose it with a change of Loro.
- **Typed text comes back with its panel (schema v8, Story 1.4).** The window hands unsent `/draft/...` text to Rust via `a2ui.typed_keep` 2 seconds after the last key and flushes immediately before dismissing, closing, or locking (`a2ui.typed_get` hydrates it back when a surface becomes live or recovers from a gap). Rust commits durably to local `typed` / `kept_typed` tables in `a2ui.db` (outside `SyncularBackend`: never replicated, never readable by agents), strictly isolated by the daemon's authoritative `(server, person)` account identity and monotonic account-transition epoch, with a required random Rust-issued `turn` token bound to `(owner_snapshot, surface_id, surface_epoch)` so omitting `turn` is refused with `INVALID_ARGUMENT` while unknown, unobserved `A -> B -> A`, post-reopen, and delayed pre-restore turns are refused with `CONFLICT` (`a2ui_typed_owner_changed`). A device that does not know yet who is signed in (its secret store does not answer) is another thing than one where nobody is: nothing is kept then (`UNAVAILABLE`, `a2ui_typed_owner_unknown`), clicks go through, and what was typed goes to whoever is known first, whose earlier text on that panel goes to its kept states where the first save does not hold it; once somebody was known, not knowing any more hides the text and refuses, and what is typed until they are known again is not kept. A panel its agent deletes while nobody is known takes the unsaved words with it. `a2ui.kept_list` exposes only owner-visible byte counts, and `a2ui.kept_remove` / `a2ui.surface_restore` never destroy another account's kept typing or commit across a mid-call owner switch. Clearing all fields or removing, shortening, or replacing persisted typed text triggers physical disk erasure (`secure_delete`, `VACUUM`, `wal_checkpoint(TRUNCATE)`) with ABA-free `erasure_pending` retry when a reader holds the database open. Secret-marked fields (including nested arrays, root `/draft`, and fields reclassified as secret on definition updates) are stripped from both live `typed` and historical `kept_typed` rows for the panel and physically erased off disk, and typed values are never logged. Both capacity trimming and 30-day expiration increment `kept_list.typed_dropped` per owner safely (clamping corrupt negative/overflow counters) whenever a kept state holding typed text is dropped. Damaged `kept_typed` rows are reported in `a2ui.state_check` (`drawable: false`, `a2ui_saved_damaged`, `parts.lost` naming `typed`), refused by `a2ui.surface_restore` without consuming the row, and demoted below intact history during trimming; corrupt live `typed` rows refuse `Restore here` before mutating the panel. `a2ui.state_export` leaves typed text out by default; only the person may pass `include_typed: true` (refused on the wire via `wire_forbid` and in the store), and `a2ui.surface_restore` restores non-secret typed text back onto the panel (preserving displaced typed text in `RestoredOver` for `Undo`).
- **One request at a time for a panel's typed text (Story 1.6).** The window's half is a module of its own (`src/lib/stores/a2ui/typed.ts`), and the mirror only tells it of each batch. A panel has at most
  one read or save under way; a redraw, a click and a flush that come meanwhile are wishes, and only the newest text is carried out, so no two answers have to be put in order. What Rust said, what was typed
  since and what is on the screen alone (sent, or secret) are three layers by pointer, and the draft is made of them. A lock, another person, a new document or a stream that opened again begins the panel anew in one place for
  all panels: hide, forget the request, read, show. Of a forgotten answer nothing is shown; that it was refused as locked, or named a turn nobody had seen, still has every panel asked once more. While a forgotten
  save may still reach the disk nothing else is written, and then the text is written again. **Defaults:** a stream that opened again with the turn the panel has hides nothing and only reads again, for a person who types on would lose the
  beginning of a word otherwise; a click waits ten seconds at most for the requests before it, and is sent where the same person is confirmed by then and the form is still the same; after that it is let go: the button is free, the text stays,
  and the person presses again; a flush of a panel that could not be read reads it first, and a stored text that is damaged holds a dismissal up only while something typed over it is not empty. **Given up:** two windows that show one panel write over each other in one case more: a field that was sent here and typed anew there, while the write that should let go of it failed, or a field cleared
  here while a read is under way that brings what the other window typed.
- **One bar at every panel (Story 1.5).** `Save state`, `Saved states N` and `Dismiss` stand under keeper's header in the panel strip and in the
  journey's slots, drawn by one component (`A2uiSurfaceHost`). Only the frame and `Dismiss` are in the first load; the bar comes with the first panel, and what
  it opens with a press. Where the bar cannot be loaded `Dismiss` stands alone. What it opens stands beside the drawing from 820 px on, over it below that, and
  in its place in a slot; the drawing stays mounted, and whatever is covered cannot be reached. `Save state` and the list of every panel are two commands of the
  module as well (`a2ui-save-state`, `a2ui-saved-states`): the second is the only way back to a panel that is gone once its notice is.
- **The person may keep a state on this device alone.** `a2ui.state_keep` puts the present state among the kept ones, by the word `saved`. Another save of theirs takes one
  of eleven and says so (`gave_way`). Whatever has to find room in the 32 MB may take one as well: the person's own dismissal or restore says that, an agent's delete or its new panel tells nobody. `saved` has no weight of its own, for an older keeper reads none above 3. It is
  what `Save state` does where no drive takes the panel, and a choice where one does. The panel, its revision and its agent know nothing of it. Unlike what
  keeper kept by itself it stays in the list when it is drawn `here`, for the person put it there. A state that would not stay is refused and not said to be kept.
- **The list is asked for by the surface.** `a2ui.kept_list {surface_id}` answers the states of the panel that surface shows or showed, and its `panel_id`: a window knows
  surfaces, and the files of a panel are told by its id.
- **A drive only where its server said so, now.** `saved_panels_outside: true` of `GET /databases` reaches the window as `savedPanelsOutside` of `accounts.domains`; it counts only while that
  answer is `current`. Silence, an older server, an answer of another time and no connection are a no, and `Save state` says which. No drive is asked for a folder or a
  file then.
- **A drive others read is chosen, never proposed.** The own drive, whose directory names the person and nobody else, is what the first save proposes. The choice is kept for the device
  in a cookie, with a digest of who read the drive then: when that changes, it is asked again with nothing proposed. The cookie names the last
  six drives saved to, so that their saved states are found, and holds that digest, no reader and nothing of a panel.
- **Asked again at the save.** The question may stand there for an hour. As `Save state` is pressed the drives are asked for once more: where the drive is gone, its server says no more that it knows such
  files, or others read it than those that were shown, nothing is written, and the question stands anew with the reason and nothing chosen. Between that answer and the write the panel's folder is found, which may read a file of up to 30 others, and one press may send the file up to three times (below), before which nobody is asked again; the server checks the right to
  write by itself, and who reads the drive at that moment is its word and not the window's.
- **Never "not saved" where that is not known, and plainly so where it is.** `files.put` queues first and may fail after that, or its answer alone may be lost. So after a failure the window looks for the very bytes of the save in the
  folder: there, it is saved. Where they are not, the same name and the same bytes are sent once more, which makes no second file: a name that is taken and in no listing is this save's own, and it is on its way. Its name is not counted up then. A refusal for the right to write or for the size
  takes the put out of the queue again, but the same words may come from the connection while it stays there. So it is believed when it comes a second time: had the one before been queued, the name would be taken. Else keeper says that it does not know, and that the file may still arrive.
- **Asking looks, a press sends.** While the end of a save is not known, the next `Save state` of that panel looks for it first and sends nothing. `Send again` does, after the drives were asked for as at a save; `Keep on this device` and `Save another` are there, and say that the file may still arrive. Where
  the person kept a state on this device since, that was their last word: `Let it be` stands first then, and nobody asks about that file any more. Such a save lies in the window's memory alone, for it holds the whole text, and is shown to the person who made it alone: after a restart nobody asks any more, and the file is in the list, on its way, or never left. A save
  that is on its way stands in the panel's list as not arrived until the drive lists it, for as long as the window is open: no operation tells which puts wait. One case is told wrongly: where a save's answer was lost and another device took the very name in the same minute, it is said to be on its way.
  Another is told late: a file that waited on this device and was refused then stays as not arrived until the window closes. Where another file has the very name of a save whose end is not known, that is said, and the way on is `Save another`.
- **A panel's folder is told by what its files hold.** The folders of its title are looked at first, then up to 30 others, the last changed first, one file of each. The folder's name is
  proposed from the title and confirmed by the person at the first save. The same is done on a drive that is chosen for the first
  time, for another device may have saved there. The file is not marked as written by the person: an agent drew what is in it.
- **Names are other people's text.** A file's name and a folder's hold at most 80 characters and 255 bytes, the ending and the number with it, and no `:`, which a drive does not take everywhere: a clock is `07.52`, there and
  wherever it is shown. A title, a value, a file's name, a drive's and a reader's are shown on one line, shortened, without a character that hides or turns text, and set apart from keeper's words.
- **A state is opened to read before it is restored.** The renderer of a live panel draws it with every field as its value and every button as its label, on a processor of
  its own with no way out. What differs from now is Rust's word; the two values are shown beside each other. What is newer or damaged is a list of values under the reason, and offers no restore.
  Who drew it stands above, in the line a panel has, as the saved state's word, whether it is a file or kept on this device.
  A panel that changes all the time is compared all the same, some 400 ms after a change and never twice at once; its redraws read the kept states again, twice a second at most, and no drive.
- **A click nobody hears is refused.** That holds for a panel from another device as it does for a restored one: no agent here holds a token of it, its agent polls the store of
  its own device, and no click arrives there, `a2ui.sync_actions` or not. `a2ui.action_emit` answers `a2ui_unheard`, the batch with the definition says `unheard`, and the panel says
  `No agent is listening to this panel.` over resting buttons; its fields can be used. A copy restored beside a slot's panel is shown in that slot, for the river has no panel strip, and comes back into it by
  the Undo of its dismissal. Restored from the list of every panel over a view without a strip, the notice has `Show`.
- **Undo is reached by the keyboard.** A `Dismiss` by the keyboard takes its button away, so the focus goes to the notice's `Undo`, which stays while it has it, and from there to the bar of the panel that is back. The pointer moves no focus.
  Where the last state cannot be drawn the notice offers no `Undo` and says why; the state is in the list, to be read.
- **Who drew it is told, not known (schema v9, Story 2.2, A2UI/AD-19).** Any agent may say any name and start a program with any environment, so an origin says who told
  it: `t3`, whose environment named the conversation (`T3CODE_THREAD_ID`) to `keeper-cli mcp`; `agent`, by `origin` of `a2ui.surface_upsert`; or there is none, and it is not known.
  The panel shows it in those words, "T3 says it is …", "The agent says it is …", "Not known who drew it", and never as confirmed. What the agent calls itself is its own word under either.
- **It is no right.** Nothing is allowed, found or refused by it, and it is no part of a caller: `keeper-runtime` hands the conversation to a `present` handler beside the caller, not in
  it. One of another shape is passed over where it comes from a connection, and refused (`a2ui_origin`) where the agent says it, for that is a mistake it can mend.
- **One variable passes.** `keeper-cli mcp` clears its environment as before; `T3CODE_THREAD_ID` alone of what T3 sets stays, and only while it holds an id: at most 512 ASCII letters, digits
  and `-._~:%`. T3 nests ids, a delegated conversation's holds its parent's with percent signs, so a UUID's shape would have refused real ones. The program says it once, in its `hello`; the
  listener looks at the shape again. A door bound to one execution draws nothing and says nothing. keeper adds the environment's id from its own companion connection where it has one
  at that moment, and does not fill it in later: that would take a guess at which T3 it was.
- **What was told first stays.** A panel has one name and one conversation. A later upsert fills what nobody said; T3's word on the conversation takes the place of an agent's, once. So an agent
  that is given another's token does not rename the panel, and a conversation goes with its environment or not at all.
- **It goes with the panel on this device.** Kept states and a dismissed panel drawn again have it. It is in no `a2ui_*` row; a panel from another device is of nobody known, and so is
  one here whose document another device put in the place of ours, for that is not what was drawn here. The window's batches carry it and an agent's do not. No door is
  told which T3 keeper is connected to, and neither is a file.
- **A file says as little of it as it can,** for nobody can take it back from those who read it, and the id of a delegated conversation holds words of its task. The name the agent gave itself
  goes in. The conversation's id goes in only where the window asks for it (`include_conversation_id` of `a2ui.state_export`, off by default), and the window asks on the person's own drive alone, so that a later
  story can find the conversation there. Without it a file says no more than `told_by: agent` and the name, and where there is no name it has no `origin`. The environment that keeper added is in no file; one the agent named stays
  beside its conversation. An agent's own export has no id either, not even the one it said, for the store does not know which drive the agent writes to; a door and the store refuse it the choice. `Save state` says what of
  this goes into the file, under who reads it: "The file also says who drew this panel, and names the T3 conversation by its id." or "The file also says which agent drew this panel."; nothing where nothing does.
  As the save is pressed the drive has to be the person's own still, or the question stands anew: the text was made for the drive that was shown.
  A name goes where the id does not, so one that holds the id of its call's conversation, in whatever letters, is refused (`a2ui_origin`); one that was told before its conversation was is left out of a file with the id.
  Nothing is rewritten: a file that waits in the queue, and every file already on a drive, keeps what it said when it was written, also where that drive gets a reader later.
- **A saved state speaks for itself alone.** `origin` in a `*.panel.json` is the file's word, whatever `told_by` stands in it: whoever can write a file on a drive writes the ids of another's
  conversation into it and computes the digest anew. So a panel restored from one, beside or here, shows "The saved state says it is …", without a title, also after a restart; the batch says so with
  `fromSaved`, for a panel restored here keeps its agent and is not marked `restored`. What was told of a panel stands behind that and comes back when its agent draws it anew with
  a state of its own. A patch does not do it, nor a drawing that brings no `state`: the saved one's values stand there still.
- **What keeper kept by itself is no file:** nobody else writes there. Put back in its own place, as the undo does, the panel is told of as it was then, T3's word with it, whatever was told since. Where
  nobody had told of it, it is not known, though the panel has a word by now: that was told of another content. So is every state a keeper of v8 kept. A copy beside is a copy, from whichever source.
- **What a file may say.** It is read for what an agent could have said; what is not that is not known, and is no damage. The
  title of a conversation is in no file, no log and no database. The window shows it beside T3's word where it has read that conversation's row already, never beside the claim of an agent or
  a file, where it would look as if keeper had looked it up.
- **Others' words stay inside their quotation.** A name and a title stand in quotes, and slanted and lighter than keeper's words around them, which no character can put on or take off. What shows
  nothing is taken out, every run of what looks like a quotation mark becomes one `'`, and what ends a sentence is dropped before a space, for a voice that speaks no quotes. What is then left with
  nothing is no name. A title has no bound of its own, so it is cut before anything looks at it. This is no full guard for the ear, commas and dashes pass; AD-19 accepts that.
- **An origin that cannot be read is not known** and takes nothing of its panel with it. A keeper of schema v8 refuses a store of v9; a store of v8 opens with every panel not known.
- **The list says what changed (Story 2.1).** Each state is compared with the one before it in its group, on this device: how many values were added, removed or changed, each
  once and counted as `a2ui.state_check` counts them, and whether the drawing did. What was typed is neither compared nor counted. A state is read once: from it the window makes a
  number for each value, with a seed of its own at every start, and compares those; no value is held, and after a removal or a new name nothing is read again. The work is cut into
  pieces of some milliseconds. An unreadable state makes two comparisons `unavailable`, and so does one with a number that a window cannot tell from the next, for nobody could say then that nothing changed. A file the listing calls larger than `a2uiKeptFileMaxBytes` is not fetched. The list of every panel compares nothing, for it would have to bring every file of the drive here.
- **A new name is a new file name and nothing else.** The time at its head and the ending `.panel.json` stay, so its text stays outside content. A name that is taken is told, not
  counted up. Kept states have keeper's words for a name and no other.
- **A removal can be undone where a drive keeps the file, and is asked first where it cannot or where others lose it.** On the person's own drive it is done at once; on a drive others
  read the question names the file and the drive. Whose the drive is, is looked at anew at that moment: where others read it by now, or nobody can say, it is asked first after all. Both offer `Undo`, the reversal of the event. There is one place for it: what is done or opened there next ends it (another deletion, a new name, a restore, `Save state`, `Saved states`, opening a state), and so does closing the panel or the dialog it stands in. It stays while the drive cannot be reached and while another file has the name, so that file has to get its other name elsewhere. A kept state, and a panel that can neither be drawn nor kept (`left`, at the end of the
  list of every panel), goes for good and is asked about.
- **One act at a time.** What a row does, `Undo` and a restore go through one gate of the bar, so no end of one takes away the `Undo` of another before it could be pressed.
- **Whatever a person did hears its end somewhere.** Under its row while that stands open, else in the bar or the dialog, else over the window, with `Undo` where there is one, and then the sentence names the state. The sentence comes before the list is read again, and the next act does not wait for that either; only a row that just got another name rests until it is read under it.
  Two things stay as they are: once the window itself closes nothing is left to say it, and beside the companion one notice stands at a time, so a later one covers the one before it and its `Undo`.
- **A kept state that is not for the account in use is listed and not deleted.** Rust hides whose text is on it, so keeper says only that it could not delete it under the present sign-in.
- **An answer that was lost is looked up, and what nobody knows is not told as "not done".** Before a change the server is asked what last became of the file (`files.history`): without
  a connection nothing is sent, so it is certain that nothing was done. After a lost answer it is asked again; where that fails too, keeper says that it does not know. A refusal is told by its own reason, and the connection is blamed only where it failed. The removal names
  the version the person saw, and a file somebody renamed, moved or removed meanwhile is left alone.
- **A copy stands beside the store before its schema is stepped.** An older keeper refuses a store of a newer schema, so a step without a copy is an installation without a way back. Before it steps,
  keeper leaves `a2ui/a2ui.db.v7`, the number saying which schema is in it: made by `VACUUM INTO` through the open store, so what lies in its log yet is there, checked (its soundness, its version, the rows of every table)
  under another name, and named last. Where that cannot be done nothing is stepped, and the panels stay closed. **The way back** is to put that file in the place of `a2ui.db`, without `-wal` and `-shm`, while no keeper runs. No
  older keeper does it by itself: what was drawn since would be gone once the newer one comes back. A copy is a second place for what a person may want gone, so it holds no typed text that was not sent, and no kept state that would
  pass its thirty days there; the log says how many of each were left out; it goes fourteen days after the stepped store first opened whole, each copy by its own days, and at once where the person removes a kept state. While that store does not open, the copy stays. Whoever sets the
  newer store aside on the way back gives it a name of another kind, such as `a2ui.db.set-aside`: this keeper lets one be that is named by its own schema or a later one, but a later keeper takes such a name for its own copy. **Known:** a store whose pages are damaged where SQLite needs them cannot be copied, so it stays closed where an older keeper still opened it. After the
  way back a store that syncs writes again from an earlier count under the same peer id; what Loro makes of that is not tried, so `a2ui.sync_target` is to be off before the copy is put back.
- **A store that does not open stops nothing else.** One of a newer keeper, a damaged one, one of which no copy could be left: `keeperd` runs on without panels, as the app does, `a2ui.*` answers `a2ui_store_failed`, and the window says in
  one sentence that agents' panels could not be opened and that everything else works. The file is left as it is. That holds for a store without its first bytes, too, where
  `keeper.db` or `wire/state.db` stands there plain; where neither tells what the device is, such a store is still taken for an encrypted one (D-118), and keeper starts closed.
- **On the River (Story 2.4, A2UI/AD-21).** `Agent surfaces` is a place of the map while at least one surface is open, with their number, and goes with the last; nobody is moved off its stone for that. What stands in a
  slot of the map, or was restored beside such a one, is drawn there and counts here as nothing. The place is on every device that keeps surfaces: no view hides them, so no hidden view takes it away.
- **It draws its own face (D-122), and is no body of the ordinary stone.** Such a face has the wider rock, no pin and no line in the kept history without a word in the map, and a panel needs all three: 648 px
  in a window of 1416x910 with the side menu open, where the list lies over the drawing, and 883 in one of 1920x1080, where it stands beside it. A map lower than 780 px has the ordinary rock: 447 px in a window of 1200x780, and there the list takes all of it. The visit
  keeps which surface stood there by its id, in memory, in the field a conversation has for it; so a step back brings that one, with its scroll. Refused: a body as Drafts has, which is pinned and written down.
- **An agent moves nobody.** A surface it opens takes no focus, opens no stone and scrolls nothing. The place says `1 new` until the person has seen it in the list or opened it, and whoever stands at another surface reads the same beside `All surfaces`. New is what
  came while this window was open and the map's feeds were there: after a start nothing is, and the list says `Opened earlier` of what was there before, for no operation tells when a surface was made.
- **One at once, else the list.** Who comes where one surface is open stands at it; with several it is the list, the newest first: its title as one plain line, who drew it in the words the panel has, and its age. That is settled as they come. Later nothing opens by itself, though only one is
  left. A surface that comes while the list stands is its last row, so that none moves from under a pointer; the order is made anew as the list is opened. The number stands beside the title, and the list reads nothing out: an agent may open and close surfaces all day. What the person does moves their focus or has a notice. Escape goes from a field to the title, from there to the list they came by, then off the stone. Alt with an arrow is the field's while somebody types, as everywhere on the map.
- **One surface stands in one place.** The stone draws it by the very content the panel strip has (`A2uiPanelContent`), with the one bar. Under a view of keeper's it draws nothing, for that view may have the strip. What is typed is in the mirror from the first key, and goes to Rust as the
  surface leaves the screen, by Back, a flag or a view, and not only after its two seconds.
- **One that goes leaves its row alone.** The list is back with the focus on the next row, also after a `Dismiss` by the keyboard; only where none is left does `Undo` have it, as in the strip. What the person did not do is said first: its agent took it away, another device
  removed it, or it made room for a newer one. Then where its last state is, with the same `Undo`, which opens it again where they still stand at the list. One that only moved to a slot is said nothing of.
  Where others go with it, the next one that is still there has the focus, and with none left the title, so that no letter falls to the map. A press right after something moved under the hand is not taken for one, for half a second: across the whole list when an open panel went; and in the list itself only on the rows from the place of the one that went downwards, and on the row that got the focus from it, so an agent that opens and closes a panel cannot freeze the rows that stood still. Whoever was writing writes on for a moment: each letter typed on a row extends that row's half second alone.
- **A wish does not wait.** `Show` of a panel that is gone says so and leads nowhere. What the person brought back may come a moment after Rust's answer: for three seconds it is theirs, no news, and opens where it was; while it is still on its way `Show` says so instead of calling it gone. A surface that is not there is opened by nothing, or an agent that gives its id to another would have moved the person.
- **`Show` leads to the stone.** Where a restored panel is not on the screen the notice leads to it there; to a view with the panel strip only where there is no river.
- **`Ask about this…`** stands at a saved state and at a panel that was saved, and is the map's own door (D-122): one line with a name and a link in the draft of a new conversation, and nothing is sent. The name is that on the drive: a state's the person gave, a folder's they confirmed at the first save, and that was proposed from the agent's
  title. The panel's link is that of its folder, on the person's own drive before any other. Without a node there is no link, and so no button: for a state on this device alone, a surface that was never saved, and a file the graph has made no node of yet, which until 2.3 is its next import.
- **A press that failed is said at the panel,** above its drawing: "The last press here may not have reached the agent. Press again if it is still needed." It is no more certain than that, for an answer may be lost after the press arrived, and stays true if another person signs in or a redraw took the button away. It is not cleared when account identity is invalidated, which also runs when pairing changes. keeper sends nothing again by itself.
  A press may fail long after it was made: typed text is waited for ten seconds, a service that does not run for longer. So the failure is heard beside the mirror and not by the bar, and is there when the person comes back. It ends with the next press on that panel and with the panel, and one that fails after its panel went is told of no other under its id.
  A waiting press that is let go because the agent changed the components meanwhile, or because Rust no longer holds a panel that still stands in the window, is said in the same way. One refused or let go under a lock stays silent, for the person sees the lock; and so does one let go at another person or another document in the panel's place, for nobody there pressed on what stands there now.
- **A redraw leaves the person where they were.** An agent that sends its components anew has the panel drawn anew. That happens in one task, so nobody sees an empty panel and its scroll stands, and the same field has the focus, the caret and the selection again: the same component, in the same place of a list, bound to the same path. No agent
  puts the focus anywhere by it. Under another binding the next letter would be written elsewhere, so there, where the field is gone, and for a button, the bar has the focus and none of its buttons does. While an input method composes a word nothing is redrawn, and then the last drawing alone; the draft is kept up with meanwhile, for kept text may come, and a person who signs out or locks takes theirs along.
- **Not here yet.** The panel's page and nodes (2.3).
- **Status / owner:** the owner asked for it on 2026-12-26, and decided on the same day that a dismissed or deleted panel leaves its last state.
