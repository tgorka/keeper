---
id: D-128
title: "A Mac listens for its phrase only while its screen is unlocked"
date: "2026-12-28"
status: decided
story: "voice/mac-stops-at-the-lock"
amends: ["D-127"]
---

# D-128: A Mac listens for its phrase only while its screen is unlocked

D-127 ended listening on an iPhone fifteen minutes after keeper left the screen and left the Mac as it was. A Mac that stays awake behind its lock, as one on its charger may for a whole night, listened and answered aloud all that time. Now its listening ends **when the screen is locked.**

- **What ends and what stays** is as on the iPhone: the microphone is let go, an answer that is on its way is read to its end first, no question is sent after that, and the switch is not touched. While such an answer is awaited, the microphone stays open and what it hears is thrown away; while it is read, the microphone is open for the stop phrase. Both are as they are unlocked, and an answer that does not come is given up after a minute. Unlocking arms the phrase again; a microphone that wakes later than its Mac is waited for, a minute long.
- **Behind another app a Mac listens on,** without a limit. There the person sits at it.
- **How it is told.** While a phrase is armed, a turn runs or the person is away, the window server is asked every two seconds whether the person's session is the one on the screen and whether that screen is locked. It is asked once more before a question is sent. No answer, and one that cannot be read, count as locked.
- **What macOS calls locked.** It says so in a word that stands in none of its headers. Others report it also as the screen saver starts or the display goes dark, though no password is asked for yet, or none at all. Then listening ends too, and comes back with the person. That errs on the quiet side, and keeper cannot tell the two apart by this word. It is still to be seen on the owner's Mac.
- **Another person's turn at the Mac** (fast user switching) counts as locked, as the screen is not this person's then.
- **Asleep a Mac does not listen.** After it wakes, the first look finds the lock, if there is one.
- **A closed lid** puts the Mac to sleep. With a screen beside it, it stays awake, and it is locked or it is not, as with an open lid.
- **Status / owner:** decided 2026-12-28; the owner.
