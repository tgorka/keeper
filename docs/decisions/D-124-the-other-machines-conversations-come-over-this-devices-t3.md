---
id: D-124
title: "the conversations of the other machines are read over this device's T3, with a second credential the person switches on"
date: "2026-12-26"
status: decided
story: "agents-in-atlas epic-sidebar-leads S3"
amends: ["D-50"]
---

# D-124: the conversations of the other machines are read over this device's T3, with a second credential the person switches on

T3 Code links machines to each other. keeper's list now holds the active conversations of those machines too. It amends D-50 in two
points: one more credential, and one more door of T3's.

- **keeper still speaks to the T3 of this device alone.** That T3 asks the others over its own links. Its socket gives linked machines'
  names and no list; its `/mcp` lists them, and refuses keeper's first credential. To pair with each machine keeper would have to speak
  to other machines, which it does not.
- **The second credential is for reading alone, and is the person's yes.** `companion.other_machines` takes it: a one-time code of T3's
  command line for `orchestration:read`, exchanged on loopback. Anything else than exactly that scope is given back. There is no setting
  beside it that could say otherwise: what the secret store holds under `companion/<environment>/list` is what the person chose. Switching it
  off and disconnecting both end it in T3; T3 lists it as "keeper list". It is kept, renewed, owed its end and never logged by the code of
  the first, and is used only while keeper holds the first.
- **Three tools, named in code.** Such a client could read every conversation's text, here and there. keeper calls
  `t3_environment_links`, `t3_thread_list` and `t3_project_list`, has no way to name another, and never asks which there are.
- **Polled, gently.** There is no stream. Links each minute; what goes on each 20 seconds while a window waits, else each minute; the whole
  list each five minutes, and when a machine answers again or something stopped going on. One question at a time to a machine, four machines at
  once, in a task of their own: a silent machine delays nobody. Each question renews the link in T3, so a link in use does not run out.
- **A row that is old says so.** A machine that does not answer, whose link ran out or was taken back, or whose T3 is too old keeps its rows
  with the time they are from, and they are never counted as live. T3 cannot tell asleep from switched off, so keeper says "does not answer".
  A link that answers is no list: only a list says that a machine is well, one that runs into keeper's limit is a machine that does not
  answer, and it is then asked after one minute, two, and each five. To update T3 is advised after a second list that was refused.
- **What could not be checked is said as that.** A renewal that failed leaves the credential that still holds, and is tried again after ten
  minutes. Where keeper cannot tell whether it holds one, Settings says so and the switch gives it back; it never says "off".
- **Nothing is changed there.** `companion.organize`, `save`, `send` and `stop` take the environment and refuse another than this device's
  before the server hears of it. A row of another machine is opened, in keeper, and that is all.
- **Asked for by name.** A page holds other machines' rows only where its reader asks (`machines`), and counts them then; every other reader
  of `companion.threads` gets this device's alone, as before. Settled, archived and saved conversations, and notices, stay this device's.
- **Status / owner:** the second credential and its switch are the owner's yes of 2026-12-25 (AA/AD-11). `/mcp` is a surface T3 may change in any
  release: on an answer keeper does not read it shows this device alone and says so.
