---
id: D-120
title: "T3 Code's client stands inside keeper's window, in a view Tauri does not know"
date: "2026-12-25"
status: decided
story: "agents-in-atlas epic-t3-inside S1"
amends: []
---

# D-120: T3 Code's client stands inside keeper's window, in a view Tauri does not know

The companion opened in a window and a process of its own. The owner asked for it inside the map as well, as the main way to work with
agents. Now a second native web view with T3 Code's own client can lie over a rectangle of keeper's page.

- **Why it had a process of its own.** A page in a Tauri window can fetch what waits for other windows, and Tauri keeps its web context and
  the cookies in it for as long as keeper runs. Neither holds for a view made beside Tauri with a web context of its own: `ipc:` is not
  registered there, and with the view its processes and its data go. Measured on a prototype with WebKitGTK 2.52.6; the live test asks
  keeper itself both questions, and without a yes to both the view is not offered.
- **Not an iframe.** T3 Code forbids framing. A proxy that took the header away would weaken it and open a port.
- **Not an interface of our own.** It would run after a program that ships several times a week. keeper draws what the map knows better:
  the list, the node and its neighbours.
- **One seat.** The view and the separate window share a sign-in and drafts, so one is open at a time.
- **Between the two windows the page is loaded anew** (2026-12-26). First the live view itself was moved. On the owner's laptop it was black in the
  other window, or showed keeper's page a second time: WebKitGTK on GTK 3 makes its connection to the graphics card once, for the window a view is
  first drawn in (`AcceleratedBackingStore::ensureGLContext`, 2.54.3). Without a card it had painted, so our tests did not see it. T3 Code keeps
  unsent text and pictures on the device, so they go along. Inside keeper's window nothing is ever loaded again.
- **Keys belong to the side that has the focus.** Only F6 (back to keeper) and F11 are taken from the view, and nothing is passed into it, so
  no key meant for the map answers an agent.
- **Linux first.** On a Mac the separate window stays until somebody tried the view there.
- **Status / owner:** the owner asked for it on 2026-12-25.
