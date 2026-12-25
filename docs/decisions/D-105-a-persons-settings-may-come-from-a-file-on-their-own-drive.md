---
id: D-105
title: "A person's settings may come from a file on their own drive"
date: "2026-12-25"
status: decided
story: "epic-home-delegated-settings S4"
amends: []
---

# D-105: A person's settings may come from a file on their own drive

`settings/keeper.toml` on the person's own drive decides keeper's settings on all their devices, or under
`[device."<id or name>"]` on one. Settings names the file beside each one it decides, and offers no change there.

- **A layer, never a copy.** Its values are read when a setting is read and are written into no database, so a line taken out
  brings back what was chosen in Settings. The epic thought of pin records; nothing reads those, and a copy can drift.
- **Over what is chosen in Settings, under every file on the device itself.** A device's own section wins over the general one
  and may set what belongs to one machine. The device is found as in the home documents: by its id, then its name.
- **Only from the one domain that is the person's own.** With two personal domains none is read, and Settings says so. A
  group's or the general domain's file is never read. Saving the file publishes nothing.
- **It never sets the address of the server it comes from.** That would lead keeper to another server, which has no such file,
  and back again; and whoever can change the file could send the person's keeper to a server of theirs.
- **What it may not set, or cannot be read, is passed over and named in Settings.** Where the whole file cannot be read, the
  last good copy stays in force.
- **The last good copy** lies beside the device's other state, for this device's user alone, tied to the server, the account and
  the domain. It holds at the start and while the drive is away. A deleted file, a sign-out and another account drop it.
- **Both ways of running.** With the background service, the service reads the file and tells the window over their own stream,
  outside the catalogue. What was chosen for the agents' part in the service moved to a slot below every file.
- **Known limits.** A setting read only at the start applies at the next one, and Settings says so.
- **Refused:** pin records; the slot of the account's git files, which that path clears; reading a group's file.
- **Status / owner:** decided and built 2026-12-25; the owner.
