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
- **Exact numbers.** `keeper-a2ui` asks for `serde_json`'s `float_roundtrip`: without it a number of 17 digits could come back changed in its last one.
  Loro, which holds a panel's state, turns it on already; it is asked for by name so that a saved state does not lose it with a change of Loro.
- **Not here yet.** Restoring in the place of the present panel, the last states keeper keeps by itself, what was typed and not sent, and the
  window's buttons. The format has room for the typed text and for who drew the panel; this keeper writes neither and passes over both.
- **Status / owner:** the owner asked for it on 2026-12-26.
