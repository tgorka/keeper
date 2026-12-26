---
id: D-116
title: "A phone and a tablet read the map, and change nothing on it"
date: "2026-12-25"
status: decided
story: "phone map 1"
amends: [D-108]
---

# D-116: A phone and a tablet read the map, and change nothing on it

D-108 bound the files module on a phone and a tablet and left the graph out, "while we are at it" being no reason. The owner wants
the river there: on 2026-12-25 he was offered the map on the phone, read only and from what the device already holds, or no
map and better Files, and answered **"mapa A"**, the first. It holds for the iPhone and for Android alike.

- **The graph module, as its reads alone.** `GraphMap` is the same module id over the same readers. It declares `graph.river`,
  `graph.view_node`, `graph.find`, `graph.search`, `graph.rules` and `graph.watch`. An operation that changes the graph
  is not refused there: it does not exist, for keeper's own window too. No queue is made and nothing is sent; one that an earlier life
  of the device left is read for what its edits say.
- **From the replica.** Each read is over the rows this device holds, as on a computer (INV-18). The map answers in a train. The rows
  are asked for when the domains are bound, before any file is opened.
- **A device its server removed shows no map**, as it opens no file.
- **No reader of files' texts**, which may fetch them: `graph.level` stays off, and `graph.rules` copies no file.
- **No search in the text of files.** The search index stays off a phone (`check:ios-graph`, `check:android-graph`), so
  `graph.search` finds names, descriptions and properties, and says so in its answer.
- **No Cypher and no vocabulary.** Each draws the whole of a domain's graph in memory. So on such a device the search bar takes words and no
  query, and nothing completes a query's names. What was saved as a query is not answered there.
- **What it costs**, over 300 000 nodes and 330 000 edges made for the purpose, on a shared Linux server (`map_tests.rs`, release build; the
  whole process, 24 MB with the replica open):

  | Read | First answer | Most memory of the process |
  | --- | --- | --- |
  | `graph.river` | 0.5 to 0.9 s | 25 MB |
  | `graph.find`, `graph.search` | 0.3 to 1.1 s | 26 MB |
  | `graph.view_node` | 2 ms | 25 MB |
  | `graph.watch`, opened | 0.2 s | 24 MB |
  | `graph.watch`, opened over 45 000 nodes | 0.4 s | 92 MB |
  | `graph.vocabulary` (left out) | 4.2 s | 1.6 GB |
  | `graph.cypher` (left out) | 9.0 s | 3.5 GB |

  A watch keeps a fingerprint of every row up to 100 000 rows and one signature above, so a drive of middling size costs it the most.
  The sample held no rows of files, which `graph.find` and the levels join, and no phone has run it yet.
- **One dependency rule is amended, knowingly.** `check:graph-boundary` kept the graph client out of every mobile build until a story
  should link it. Now the app alone may, through `keeper-daemon`; the notification extension and every other crate still may not.
  The app gains `keeper-graph` and `keeper-cypher`, keeper's own, and no crate of anybody else. The query worker, GraphQLite, a person's
  graph reader (`human-reads`) and the search index stay forbidden.
- **Pages are written in Keeperbook, as before**, through the files module (D-108). Read only is said of the map: a file opened
  from it is shown and not written in, and a Keeperbook page opened there is the page, for reading.
- **Amended 2026-12-26: on a tablet the way to writing starts on the River.** The owner's words: "w tablecie keeperze nie widze
  river oraz keeperbook to bardziej nazwa na caly laptop - chce moc pisac rysikiem notatki wewnatrz river (z uwzglednieniem
  zablokowania touch poza rysikiem - to jak teraz dziala jest ok - chce cos takiego dla river)". The first step: a tablet
  starts on the River, and one press on a page of Keeperbook on the map, or **New Keeperbook page**, opens it to be
  written in, in Keeperbook's own view over the map. The map stands still under it and is there as it was on the way back. It still
  changes nothing itself. That a phone stays as it was is our reading: the owner spoke of the tablet alone.
- **Decided by the owner on 2026-12-26, by pictures of both ("jak polecasz"):** on a tablet the pen writes in the full room over the
  map, and on no stone of the map. "Pen only" is one setting for the page and the map; on the map it locks the stones, the rows
  and the flags. Its own switch always answers a finger, in every layout, so that nobody without the pen is stuck.
- **No connections on a file, no conversation and no comments beside it.** The connections are read by a query, and the companion is
  not on such a device.
- **Refused:** binding the whole module and hiding its changes in the interface, which leaves the way open to every other caller; a
  second reader of the map for phones.
- **Open:** time, memory and battery on a real phone and a real tablet.
- **Status / owner:** decided 2026-12-25 by the owner ("mapa A"); built the same day.
