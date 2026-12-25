---
id: D-104
title: "A new person starts from the organisation's templates, once"
date: "2026-12-25"
status: decided
story: "epic-home-people-and-teams S2"
amends: []
---

# D-104: A new person starts from the organisation's templates, once

The general domain may hold `template/…` rows. Until now nothing read them. A new device takes from them what nobody has
chosen, and never asks again.

- **Only what has no record and no value here.** A choice made in the seconds after the sign-in wins. A seeded value that is
  changed or removed later does not come back.
- **What holds for the whole person is seeded on their first device alone.** On a second one it would change the first, for a
  key they never touched. The second takes the templates of its device class, and the person's own settings as before.
- **Not before both are wholly here:** the person's records and the general domain's rows. An empty copy that has not arrived
  looks like "no template". They may come hours after the sign-in, and are taken then, without a restart.
- **A mark on the device, `account.<id>.seeded`, that never leaves it.** `pending` from the sign-in on, so that one cut half way
  is not taken for a device in use; `1` when it is done. A device in use before this release gets `1` at its first start, so
  an update changes nobody's settings. Signing out clears it.
- **A template that cannot be read is skipped and logged**, and so is a single value of the wrong shape. The rest is seeded.
- **Known limits.** With the background service no settings record of a person syncs at all today, so nothing is seeded there; a
  fresh install starts without the service. The pins of `template/keeper.toml` are written as the contract says, and nothing
  reads pins yet.
- **Refused:** telling a new device by the move's mark alone, which a cut sign-in has too.
- **Status / owner:** decided and built 2026-12-25; the owner.
