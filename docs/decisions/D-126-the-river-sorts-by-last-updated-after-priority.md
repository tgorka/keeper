---
id: D-126
title: "The river sorts by last updated after priority where no sort was saved"
date: "2026-12-27"
status: decided
story: "river/sort-updated"
amends: ["D-54"]
---

# D-126: The river sorts by last updated after priority where no sort was saved

Where nobody saved a `view.sort` on a stone, River sorts its members by **`keeper:priority` → last updated DESC → `title` ASC → `id` ASC**. Every explicitly saved `view.sort` (`updated`, `date`, `title`, `order`, or a property key) stays intact, and `keeper:priority` remains the first sort key under every mode.

- **Priority still goes first.** Numbers `00` to `99` sort ascending, and what has no priority comes after what has one, under `updated` just as under `date`, `title`, `order` and property sorts.
- **New sort `updated` (labelled `Updated`), and the new default.** Within one priority, the most recently updated node or file stands first, and ties or missing timestamps fall back to `title` ASC, then `id` ASC. Both single-drive reads (`graph.river`, `graph.find`, `graph.level`, `graph.view_node`) and multi-drive merges (`All drives` and shared folders in `Atlas`) default to `updated` whenever no sort was chosen (`sort_chosen: false`), replacing D-54's unchosen `order`/`title` split.
- **One last-updated rule, without a migration.** Following D-110 (`times.rs`), a node's last update time is the later of `kg_nodes.updated_event_id` and — when the node points to a file or folder in the same domain (`file_ref::named`) — `files_entries.updated_event_id`, decoded from the 48-bit millisecond timestamp prefix of its ULID. The 10-character uppercase Crockford Base32 prefix compares in exact millisecond order in SQLite (breaking exact millisecond ties by `title`, `id` rather than random ULID bits) and is exposed on `GraphRiverNodeVm` as optional `updated_ms` so `All drives` orders cross-drive items identically to single-drive SQL. For a folder shared across drives, its stone takes the latest `updated_ms` of its visible members.
- **Safe fallback on simplified replicas.** `Graph` probes once whether `kg_nodes.updated_event_id` and `files_entries(id, domain, updated_event_id)` exist. When `files_entries` or its column is absent, reads fall back to `kg_nodes.updated_event_id` alone; when neither is present (or an event id is not a ULID), `updated_ms` is absent (`NULL`) and rows fall back cleanly to `title`, `id` without SQL errors.
- **One query, primary-key lookup.** `files_entries` is probed by its primary key `id` inside the single member/search query (zero N+1 round-trips and zero full scans on `files_entries`), keeping large folders such as `media/recordings` fast.
- **Stone and inspector menus.** Stone sort menus offer `Updated`, `Date`, `Title`, `Order` (`Updated`, `Date`, `Title` when filtering/searching); the Inspector's View sort selector offers the same four choices after priority.
- **Status / owner:** decided and built 2026-12-27; the owner.
