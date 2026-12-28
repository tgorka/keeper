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
  or not at all. Too large, damaged and from a newer keeper are three answers. The digest inside only tells that somebody changed the file: anybody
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
- **One bar at every panel (Story 1.5).** `Save state`, `Saved states N` and `Dismiss` stand under keeper's header in the panel strip and in the
  journey's slots, drawn by one component (`A2uiSurfaceHost`). Only the frame and `Dismiss` are in the first load; the bar comes with the first panel, and what
  it opens with a press. Where the bar cannot be loaded `Dismiss` stands alone. What it opens stands beside the drawing from 820 px on, over it below that, and
  in its place in a slot; the drawing stays mounted, and whatever is covered cannot be reached. `Save state` and the list of every panel are two commands of the
  module as well (`a2ui-save-state`, `a2ui-saved-states`): the second is the only way back to a panel that is gone once its notice is.
- **The person may keep a state on this device alone.** `a2ui.state_keep` puts the present state among the kept ones, by the word `saved`. Another save of theirs takes the first
  of eleven and says so (`gave_way`), and so does whatever has to find room in the 32 MB. `saved` has no weight of its own, for an older keeper reads none above 3. It is
  what `Save state` does where no drive takes the panel, and a choice where one does. The panel, its revision and its agent know nothing of it. Unlike what
  keeper kept by itself it stays in the list when it is drawn `here`, for the person put it there. A state that would not stay is refused and not said to be kept. An older keeper does not list
  it and keeps the rest.
- **The list is asked for by the surface.** `a2ui.kept_list {surface_id}` answers the states of the panel that surface shows or showed, and its `panel_id`: a window knows
  surfaces, and the files of a panel are told by its id.
- **A drive only where its server said so, now.** `saved_panels_outside: true` of `GET /databases` reaches the window as `savedPanelsOutside` of `accounts.domains`; it counts only while that
  answer is `current`. Silence, an older server, an answer of another time and no connection are a no, and `Save state` says which. No drive is asked for a folder or a
  file then.
- **A drive others read is chosen, never proposed.** The own drive, whose directory names the person and nobody else, is what the first save proposes. The choice is kept for the device
  in a cookie, with a digest of who read the drive then: when that changes, it is asked again with nothing proposed. The cookie names the last
  six drives saved to, so that their saved states are found, and holds that digest, no reader and nothing of a panel.
- **Asked again at the save.** The question may stand there for an hour. As `Save state` is pressed the drives are asked for once more: where the drive is gone, its server says no more that it knows such
  files, or others read it than those that were shown, nothing is written, and the question stands anew with the reason and nothing chosen. Between that answer and the write the panel's folder is found, which may read a file of up to 30 others; the server checks the right to
  write by itself, and who reads the drive at that moment is its word and not the window's.
- **Never "not saved" where that is not known, and plainly so where it is.** `files.put` queues first and may fail after that, or its answer alone may be lost. So after a failure the window looks for the very bytes of the save in the
  folder: there, it is saved. Where they are not, the same name and the same bytes are sent once more, which makes no second file: a name that is taken and in no listing is this save's own, and it is on its way. Its name is not counted up then. A refusal for the right to write or for the size
  takes the put out of the queue again, but the same words may come from the connection while it stays there. So it is believed when it comes a second time: had the one before been queued, the name would be taken. Else keeper says that it does not know, and that the file may still arrive.
- **Asking looks, a press sends.** While the end of a save is not known, the next `Save state` of that panel looks for it first and sends nothing. `Send again` does, after the drives were asked for as at a save; `Keep on this device` and `Save another` are there, and say that the file may still arrive. Where
  the person kept a state on this device since, that was their last word: `Let it be` stands first then, and nobody asks about that file any more. Such a save lies in the window's memory alone, for it holds the whole text, and is shown to the person who made it alone: after a restart nobody asks any more, and the file is in the list, on its way, or never left. A save
  that is on its way stands in the panel's list as not arrived until the drive lists it, for as long as the window is open: no operation tells which puts wait. One case is told wrongly: where a save's answer was lost and another device took the very name in the same minute, it is said to be on its way.
- **A panel's folder is told by what its files hold.** The folders of its title are looked at first, then up to 30 others, the last changed first, one file of each. The folder's name is
  proposed from the title and confirmed by the person at the first save. The same is done on a drive that is chosen for the first
  time, for another device may have saved there. The file is not marked as written by the person: an agent drew what is in it.
- **Names are other people's text.** A file's name and a folder's hold at most 80 characters and 255 bytes, the ending and the number with it, and no `:`, which a drive does not take everywhere: a clock is `07.52`, there and
  wherever it is shown. A title, a value, a file's name, a drive's and a reader's are shown on one line, shortened, without a character that hides or turns text, and set apart from keeper's words.
- **A state is opened to read before it is restored.** The renderer of a live panel draws it with every field as its value and every button as its label, on a processor of
  its own with no way out. What differs from now is Rust's word; the two values are shown beside each other. What is newer or damaged is a list of values under the reason, and offers no restore.
  A panel that changes all the time is compared all the same, some 400 ms after a change and never twice at once; its redraws read the kept states again, twice a second at most, and no drive.
- **A click nobody hears is refused.** That holds for a panel from another device as it does for a restored one: no agent here holds a token of it, its agent polls the store of
  its own device, and no click arrives there, `a2ui.sync_actions` or not. `a2ui.action_emit` answers `a2ui_unheard`, the batch with the definition says `unheard`, and the panel says
  `No agent is listening to this panel.` over resting buttons; its fields can be used. A copy restored beside a slot's panel is shown in that slot, for the river has no panel strip, and comes back into it by
  the Undo of its dismissal. Restored from the list of every panel over a view without a strip, the notice has `Show`.
- **Undo is reached by the keyboard.** A `Dismiss` by the keyboard takes its button away, so the focus goes to the notice's `Undo`, which stays while it has it, and from there to the bar of the panel that is back. The pointer moves no focus.
- **The list says what changed (Story 2.1).** Each state is compared with the one before it in its group, on this device: how many values were added, removed or changed, each
  once and counted as `a2ui.state_check` counts them, and whether the drawing did. What was typed is neither compared nor counted. A state is read once: from it the window makes a
  number for each value, with a seed of its own at every start, and compares those; no value is held, and after a removal or a new name nothing is read again. The work is cut into
  pieces of some milliseconds. An unreadable state makes two comparisons `unavailable`, and so does one with a whole number that a window cannot tell from the next, for nobody could say then that nothing changed. The list of every panel compares nothing, for it would have to bring every file of the drive here.
- **A new name is a new file name and nothing else.** The time at its head and the ending `.panel.json` stay, so its text stays outside content. A name that is taken is told, not
  counted up. Kept states have keeper's words for a name and no other.
- **A removal can be undone where a drive keeps the file, and is asked first where it cannot or where others lose it.** On the person's own drive it is done at once; on a drive others
  read the question names the file and the drive. Both offer `Undo`, the reversal of the event. A kept state, and a panel that can neither be drawn nor kept (`left`, at the end of the
  list of every panel), goes for good and is asked about.
- **An answer that was lost is looked up, and what nobody knows is not told as "not done".** Before a change the server is asked what last became of the file (`files.history`): without
  a connection nothing is sent, so it is certain that nothing was done. After a lost answer it is asked again; where that fails too, keeper says that it does not know. A refusal is told by its own reason, and the connection is blamed only where it failed. The removal names
  the version the person saw, and a file somebody renamed, moved or removed meanwhile is left alone.
- **Not here yet.** Who drew the panel (`origin`, Story 2.2), the panel's page and nodes (2.3) and its place on the river's stone (2.4).
- **Status / owner:** the owner asked for it on 2026-12-26, and decided on the same day that a dismissed or deleted panel leaves its last state.
