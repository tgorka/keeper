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
- **Bounds.** At most 20 panels, 10 states of each, 32 MB together, 30 days (`a2uiKept*` in `limits.json`), and at most 64 KiB of unsent typed text per panel (`a2uiTypedMaxBytes`). Under each of the first three, panels without typed text go before panels with typed text, and within each group the lowest of four kinds goes
  first, and of one kind the oldest in the order they were kept: what an agent or another device only changed (`replaced`, `changed_elsewhere`); what an agent deleted; what was
  lost (`evicted`, `refused`, `replaced_elsewhere`, `removed_elsewhere`), for an agent can bring that about by drawing, here and on another device; and what a person's act left
  (`restored_over`, `replaced_by_person`, `dismissed`). So no calls of agents, on whichever device, remove a state a person's act left or unsent text a person typed. When a kept state holding typed text is dropped under a bound, `a2ui.kept_list` reports `typed_dropped` for that account so nothing typed vanishes silently.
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
- **Not here yet.** Who drew the panel (`origin`) and the window's Save/Restore buttons (Story 1.5). The format has room for `origin`; this keeper writes none yet.
- **Status / owner:** the owner asked for it on 2026-12-26, and decided on the same day that a dismissed or deleted panel leaves its last state.
