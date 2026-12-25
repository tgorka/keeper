---
id: D-108
title: "A tablet binds the domains it holds, for its files alone"
date: "2026-12-25"
status: decided
story: "keeperbook 4.1"
amends: []
---

# D-108: A tablet binds the domains it holds, for its files alone

keeper on Android had the person's drives in a replica and still answered every `files.*` operation with `not_held`: phones
bound no domain. Now the shell of a phone or a tablet binds the files module, with live files, to the domains the device holds.

- **Files, and nothing else.** `files.*` and `files.live_*` answer keeper's own window as on a laptop, over the replica's own
  connection. Graph, search, notes, jobs, sessions, the socket, the companion and `app.home` stay off. The app links no crate
  it did not link before.
- **One rule for when to bind.** Laptop and phone share it: at the start, and again whenever the paired server or a replica
  changes. A call that comes before the first binding waits for it, thirty seconds at most.
- **An open live page outlives a binding.** It belongs to the core. When its domain is opened anew it goes on over the new
  replica; when the domain goes, the page is told that its file closed.
- **What is on the disk when the app is killed.** Every edit older than half a second is a commit in the replica's outbox. When the app
  goes behind others, and while there is no connection, the page's unsent work is kept as a draft too. The commit alone is not
  enough: the server closes a file nobody is present on after five minutes and refuses the commit afterwards. The draft is then
  merged into the file as it is, once, also when nobody opens the page again.
- **A page edited live gets no conflict copy.** A put with an old base (a folder round, or a put that waited for a connection)
  is merged into the live file, three ways, from the text it was made from. This holds on laptops too. A file nobody has open
  live keeps its rule: a conflict copy, and no merge.
- **The same on the iPhone.** It is one code path, and the iPhone's graph rules allow it. A second path only to keep the iPhone
  as it was would be more code, not less.
- **Without a connection since the start** a tablet reads what it has, and a put waits. A live page needs the server once to
  open; until then the page is edited as an ordinary file. A device the server removed reads nothing.
- **Refused:** Tauri commands of our own beside the Core API, which would be a second door to the same files; the other modules
  "while we are at it"; a foreground service that keeps the connection in the background.
- **Open:** no device has run it. Whether Android tells the page in time that the app is being left is to be seen there; without
  that word the outbox and the last draft are what is on the disk.
- **Status / owner:** decided and built 2026-12-25 with story keeperbook 4.1. It was the builders' choice; the owner was told, not asked.
