---
id: D-110
title: "A node's dates come from the events on this device"
date: "2026-12-25"
status: decided
story: "epic-node-facts S2"
amends: []
---

# D-110: A node's dates come from the events on this device

`graph.view_node` answers `times`: when a node was made and last changed, and whose each of the two was. The Inspector shows
them as `Created` and `Modified`. The summary shows both local days and how long ago each was. All properties adds the
local time and any known writer.

- **Both days stay in sight.** On a wide map they sit beside the other facts. The destination and `Copy` sit below the
  name (D-109) even when either day reads `Not known here`. This leaves ten rows on the writing stone after a file click
  at 1416 × 910 in the 2026 folder.
- **The named events, no search.** A node and the file or folder it stands for each name their first and their last event. The
  earlier of the first ones made it, the later of the last ones changed it. Each row is read by its key, so a long history costs
  what a short one does. A tag or a link is a row of its own, and no change of the node.
- **The time is the server's**, when it took the event. The server mints an event's id in the very moment it writes as
  `recorded_at_ms`, so where the event's row is not on this device its id says the same moment, to the millisecond. An edit
  that waits on this device moves no date. A file's `mtime_ms` and `keeper:modified_at` are never read.
- **The document's own word wins for `Created`** (`keeper:created_at`, as notes read it). Nobody is named beside it, for the
  history does not say who made it on that date.
- **Not known is said.** Where the file's or folder's own row is not on this device, or an event that is not here has an id
  that is no ULID, the date is absent and reads `Not known here`. The oldest event at hand never stands in for it.
- **Whose it was** is what the event says: you, another person, an agent or a program (a tool or a job). An import, and an event
  that does not say on what basis it was accepted, name nobody. Neither does an id alone: without the event's row the date
  stands without a name.
- **Nothing in `graph.river`:** a frame of the map does not pay for what only the Inspector shows.
- **Known limits.** A file taken over from elsewhere is as old as the day its drive took it in, unless its document says
  its date. Whose a file's change was is not known on this device yet, for no device of keeper follows the drives' events
  (`files_page`); a window without the graph's history names nobody at all. Before a device follows them, one rule has to be
  settled: what a person proposed and another approved would read `by a program`, as D-89 has it for addresses.
- **Refused:** the oldest event at hand or a file's `mtime_ms` in the place of what is not known; following more events for
  the names alone.
- **Status / owner:** decided and built 2026-12-25; the owner.
