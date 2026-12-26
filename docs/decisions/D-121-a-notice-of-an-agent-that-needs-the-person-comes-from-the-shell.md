---
id: D-121
title: "keeper's shell tells the person that an agent needs them, and what they have seen counts as told"
date: "2026-12-26"
status: decided
story: "agents-in-atlas epic-no-desktop-missed S5"
amends: []
---

# D-121: keeper's shell tells the person that an agent needs them, and what they have seen counts as told

T3 Code's page inside keeper may show no notices. keeper now shows one for each request of an agent's, and a press on it opens the conversation.

- **The core says who waits, the shell decides.** `companion.needs` answers which conversations wait, by a digest of environment, conversation
  and request, and no webview may ask it. What was told, what is on the screen and the quiet rules are the shell's: it alone knows them. The
  told digests are in `companion/told`, at most 500.
- **What the person has before them counts as told**, also when they leave it unanswered. A notice at the moment they turn away would tell
  them what they just read. "Before them" is: on the screen, in the window with the focus.
- **Do Not Disturb only delays.** A chat message missed under it stays in the chat; an agent stands still until it is answered. So what
  still waits when it ends is told then, once.
- **Over D-Bus on Linux, not the notification plugin.** The plugin hears no press and takes no notice back. The one action is `default`,
  the notice itself; no approval is offered, for one given to a line of text is given blindly. A number of a notice is kept with the
  service that gave it, since a service started again counts anew.
- **The page opens it.** Where conversations open is the page's to know, so the press goes there, and keeper's window comes forward only
  when it opens in it.
- **On this device alone, in no file.** The setting never travels: a computer that nobody sits at may stay quiet.
- **Status / owner:** the first and fourth follow the architecture (AA/AD-7); the second and third were chosen while building and are the
  owner's to change.
