---
id: D-111
title: "A press on a file opens the Inspector"
date: "2026-12-25"
status: decided
story: "epic-node-facts S3"
amends: ["D-47"]
---

# D-111: A press on a file opens the Inspector

D-47 had the Inspector open only when asked for. A press on a file of the river map now selects it and opens the Inspector
folded, wherever a file is a row: in the river, on a small stone, in a search's answer and its table.

- **The first press never waits for a second.** The Inspector takes room as it opens, so the second press of a double press may
  have another row under it, or the Inspector. The first is remembered: the second opens that file and reaches nothing else.
- **The row keeps the focus and stays in sight,** where the webview gives a pressed button no focus too. A small stone that the
  Inspector leaves no place for is brought back to the bank.
- **Closed stays closed until a file is pressed again.** The arrow keys and Enter open none. One that was unfolded is not folded
  by the next press.
- **Changes in the Inspector are not lost by a press on another file.** Selection and Inspector stay, and keeper says to save or
  cancel first. The second press still opens the other file.
- **On a phone without room for both the Inspector stays closed,** and the row's menu has it.
- **Refused:** waiting a moment after each press to see whether a second comes; opening it for a folder, which is entered.
- **Status / owner:** decided and built 2026-12-25; the owner.
