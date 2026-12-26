---
id: D-109
title: "A node says what it stands for, by one closed list"
date: "2026-12-25"
status: decided
story: "epic-node-facts S1"
amends: []
---

# D-109: A node says what it stands for, by one closed list

Every row, stone, result and flag of a node on the river map has a small mark that says what the node stands for, and the
Inspector says the same with where that leads. Rust says it of what lies in a drive (`stands_for`), the node's `source` of
what lies outside keeper (D-83), and one table on the map (`reference.tsx`) has the icon and the words of each.

- **The list is closed.** `file`, `folder`, `setting` and `graph` come from Rust. `setting` is the drive's settings folder
  (`keeper:module` is `settings`), what lies directly in it, and a node that says what it configures (`keeper:configures`).
  `graph` is a node that names no file and no folder. The map has one more, `live`: a folder of a module that keeper reads
  as it is now (activity, sync, devices, tokens, logs, jobs, notifications, versions).
- **The first that is so wins:** `source`, then `live`, then `stands_for`; and in Rust `keeper:configures` before the
  settings folder, and that before file and folder.
- **Absent is not known.** `stands_for` is absent for what `source` says, for a node whose locator names nothing of its own
  drive, and from an older keeper. Then there is no mark and no line, and never a guess.
- **The path is made of the rows on this device,** for one node at a time (`graph.view_node`), never in a frame. Where a row
  of the way is missing it is absent, and the Inspector says that the place is not known here.
- **A folder has a `locator` too, with its kind and its path alone.** Its `entry_id` stays empty: callers take one for a file.
- **A stone of several drives has the first drive's mark,** but a folder in any of its drives on the map wins over the graph
  alone, and a stone that is a live module in any of them says so. The Inspector's line is of the drive it shows.
- **A row of a query's answer draws at most 180 nodes, no longer 200.** Each carries its path from the root, and what each
  folder on it stands for is said there too: the folders something was found in stand on the map. The answer's 3 MB stay.
- **The mark comes with the map and the line with the Inspector.** The map's first chunk has little room left, so the mark takes
  only icons keeper has loaded by then, and the destinations and `Copy` (`reference-line.tsx`) come with the press that opens
  the Inspector.
- **Refused:** a second list of words anywhere else; a mark that replaces the icon of a file's kind; a line that opens
  something, which the card of the source does.
- **Status / owner:** decided and built 2026-12-25; the owner.
