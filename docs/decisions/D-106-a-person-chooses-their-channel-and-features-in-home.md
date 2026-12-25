---
id: D-106
title: "A person chooses their channel and features in Home"
date: "2026-12-25"
status: decided
story: "epic-home-people-and-teams S1"
amends: []
---

# D-106: A person chooses their channel and features in Home

Home's "This device" group changes the person's own `keeper/channels.toml` and `keeper/features.toml`, for all their devices
or for this one, and takes a choice back. It is published under their sign-in, and their other devices follow.

- **The window alone, in both ways of running.** `home_choose` is no operation of the catalogue: no agent, program or other
  door changes how keeper looks for a person. A test pins who calls it.
- **One value, every other byte as it was.** keeper finds the value's place in the text and changes only that: comments, line
  ends and the order of keys stay. It writes into the table that already is this device's, and never makes a second one.
- **The newest text, under one lock.** What waits on this device is newer than the row, so two quick clicks both stand, away
  from the network too, and go out once.
- **A file of the same is changed first, then the row.** A person may keep the document in `settings/`. Cut between the two,
  the choice is in the file and saving it publishes it. The other way round, the file's old text would win at its next save.
  Where the file holds something not yet published, nothing is changed and Home points at the file.
- **Said before the person tries:** no delegation and who can give it, two personal drives, a document that cannot be read. A
  locked feature, a channel not allowed and Settings have no control.
- **Shown, Shown on nightly only, Hidden**, with who set it. What only this device has is never shown as the choice for all.
  A feature without a view yet is left out. Home says that hiding takes away no access.
- **Refused:** writing the document anew from its parts, which loses comments; the row before the file.
- **Status / owner:** decided and built 2026-12-25; the owner.
