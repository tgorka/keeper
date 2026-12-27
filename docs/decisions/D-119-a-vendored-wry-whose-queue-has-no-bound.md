---
id: D-119
title: "A vendored wry whose queue to Android's main thread has no bound"
date: "2026-12-26"
status: decided
story: "keeperbook 4.2"
amends: ["D-39"]
---

# D-119: A vendored wry whose queue to Android's main thread has no bound

D-39 names the published crates keeper builds from its own copy. One more: `tools/wry`, wry 0.55.1, the layer under Tauri that shows
keeper's page.

- **Why.** wry hands its work to Android's main thread through a queue that holds 8. When Android makes keeper's window again, the main
  thread, the only one that empties the queue, waits for room in it for good. On an emulated tablet keeper froze 4 times in 10; with the
  copy 0 in 35.
- **What.** One line differs from the published crate: the queue has no bound. `tools/wry/VENDORED.md` has the exact difference, the version
  and the checksum. D-39's rule holds for it: no other edit is made inside.
- **First the cause.** Android's manifest names the changes of a device that keeper takes without a new window (font, display size,
  keyboard, mouse, colours, screens), so most of them never come to the queue. The copy is for the rest.
- **Refused:** a longer queue with a bound, which only makes the freeze rarer.
- **Removal:** when a wry that Tauri asks for has no bounded queue there (0.57.0 still has it). Delete the directory and its
  `[patch.crates-io]` line, run `cargo update -p wry`, and run the device test `anActivityPutBackDoesNotReopenTheShelf`: it freezes where
  the queue is still bounded.
- **Status / owner:** decided and built 2026-12-26 with story keeperbook 4.2. It was the builders' choice; the owner was told that a freeze is
  mended, not asked how.
