# The agent-conversation contract

keeper keeps an agent's conversations — sessions, messages, answers as they stream, reasoning,
tool calls, approvals, claims and attachments — as rows of a [syncular](https://syncular.dev)
database that the person runs, replicated into a local SQLite on every device and every agent
instance that subscribes to it (D-37). This directory is the contract between those replicas and
the server: the tables, their scopes, the ids, and the rules a server enforces. keeper is a client
of it; any server that serves this schema and enforces these rules is a server for it, and one
server may serve several databases from it, each its own partition with its own directory (D-4:
keeper ships no server URL).

| file | what it is |
| --- | --- |
| `syncular.json` | the manifest: the tables in bootstrap order, their scope patterns, the subscription templates clients request |
| `migrations/NNNN_name/up.sql` | the column shapes, primary keys, indexes and declared references; append-only |
| `queries/*.syql` | the named queries: `sessionPage` and the reads a client's windows answer |
| `syncular.migrations.lock.json` | the locked migration history (generated; never edited by hand) |
| `syncular.ir.json` | the neutral schema IR a native client loads at runtime (generated) |
| `syncular.generated.ts` | `schema`, a `ServerSchema`, and the row types (generated) |
| `syncular.queries.ir.json`, `syncular.queries.ts` | the analysed queries and their descriptors, with the relation plans a server registers (generated) |
| `limits.json` | the bounds both sides read: `attachmentMaxBytes` (26,214,400), the most bytes one attachment's blob may have; `filePartThresholdBytes` (67,108,864), the largest file that goes in one presigned `PUT`; `filePartBytes` (67,108,864), the size of every part but the last, grown to `ceil(size / 10000)` rounded up to a MiB when needed (no file size bound); `graphMaxEvents` (100,000), the longest accepted graph prefix one generation may hold; `graphMaxEntities` (1,000,000), the most graph entities one generation may hold; `graphExportMaxBytes` (1,073,741,824), the most bytes one graph export may have; `settingValueMaxBytes` (16,384), the longest `value` a `settings_values` or `config_values` row holds before it must be a blob (*Settings*); the river journey's bounds (keeper's `keeper-graph-api` reads them for `graph.river` and `graph.find`, RJ/AD-3): `graphRiverMaxStones` (16), the most stones one journey frame draws, `graphRiverMaxRows` (8), the most rows one stone lists, and `graphFindPage` (100), the most hits one `graph.find` page answers; `modelFileMaxBytes` (5,368,709,120), the most bytes one file of a published model set may have, sent in one presigned `PUT` on the admin path (*Model sets*); and the generic job bounds (*Jobs*): `jobRowMaxBytes` (65,536), the most bytes an encoded `jobs.*` command, and so a row it writes, may have; `jobInlineMaxBytes` (16,384), the most canonical bytes of an inline `input` or `result`; `jobNoteMaxBytes` (1,024), the most bytes of a progress note or a failure's sentence; `jobRefsMax` (64), the most references one job's input may name; `jobEffectsMax` (256), the most effects one completion or failure may report; `jobPlanMaxBytes` (1,048,576), the most bytes of a plan blob; `jobOpenMaxPerDomain` (10,000), the most jobs not yet ended one domain may hold; `jobAttemptsMax` (10), the highest `max_attempts`; `jobLeaseMinMs` (10,000) and `jobLeaseMaxMs` (600,000), the shortest and longest lease a claim may ask for; and the A2UI bounds (keeper's `keeper-a2ui-api` reads them as `LIMITS`; E01 story 2 may retune them): `a2uiMaxSurfaces` (16), the most surfaces one device's store holds; `a2uiBatchMaxBytes` (65,536), the most bytes of one batch's JSON (an upsert's or a patch's input); `a2uiBatchMaxMessages` (16), the most messages one batch may carry; `a2uiMaxComponents` (128), the most components one surface's definition may have; `a2uiStringMaxBytes` (8,192), the most bytes of one string in a definition or in state; `a2uiTemplateMaxItems` (500), the most items one `List` template may render; `a2uiStateMaxBytes` (1,048,576), the most bytes of one surface's `/state` as JSON; `a2uiMaxRetainedActions` (100), the most actions one surface's log keeps; `a2uiCompactAfterDeltas` (64), the deltas after which a surface's state is compacted into a new snapshot; `a2uiSurfaceIdleTtlMs` (3,600,000), how long a surface with no upsert, patch, action or dismissal stays before a create may evict it; `a2uiPresentMaxPerMinute` (600), the most `present` calls one device takes in a minute; `a2uiCoalesceWindowMs` (250), the window within which a replica coalesces one surface's deltas before it writes; `a2uiBlobMaxBytes` (4,194,304), the most bytes of one surface's snapshot or delta blob, header included (*A2UI*): a store refuses a larger one before decoding it and never writes one to a replica; `a2uiJsonMaxDepth` (64), the most nested containers (objects and arrays) of one stored definition (its envelope and `components` array included) or one action's `context`, the JSON cells syncular takes at most that deep: a store refuses a deeper one with `a2ui_json_depth` rather than hold what can never sync; `a2uiKeptFileMaxBytes` (2,097,152), the most bytes of one saved state's file (*A2UI*, *Saved states*): a larger one is neither written nor read; `a2uiKeptFileMaxTags` (16), the most tags such a file has; `a2uiKeptMaxPanels` (20), `a2uiKeptMaxStates` (10), `a2uiKeptMaxBytes` (33,554,432) and `a2uiKeptTtlMs` (2,592,000,000, thirty days), how many panels, how many states of each, how many bytes together and how long a device keeps last states of panels (*Kept states*): the panels and the states are counted for what the person saved there and for what keeper keeps by itself apart, and `a2uiKeptReplacedEveryMs` (3,600,000), how often at most it keeps one of a panel that is only changed; `a2uiTypedMaxBytes` (65,536), the most bytes of one panel's unsent typed text as JSON; and `a2uiOriginNameMaxBytes` (120) and `a2uiOriginIdMaxBytes` (512), the most bytes of the name an agent says it goes by and of the id of the T3 conversation, or of its environment, that it draws in (`origin`, *Saved states*). No server reads these; the rooms bounds (*Rooms*): `roomTitleMaxBytes` (200), the longest `rooms.title` in UTF-8 bytes; `roomMaxMembers` (64), the most current members a room may hold (and the most addressees in `to_actors`); `roomMessageMaxBytes` (65,536), the most UTF-8 bytes of one `room_messages.body`; `roomMetadataMaxBytes` (8,192), the most canonical UTF-8 bytes of `room_messages.metadata`; `roomJsonMaxDepth` (16), the most nested containers in `room_messages.metadata`; `roomUnusedIdsWindow` (16), the unused `<clientId>.<n>` room ids pre-granted per person's device client; and the live-file bounds (*Live files*): `filesLiveMaxBytes` (524,288 — 512 KiB), the most bytes of a file opened live and of its materialized UTF-8 text; `filesLiveCrdtMaxBytes` (4,194,304 — 4 MiB), the most bytes of an incoming or merged `files_live.crdt` column, which grows with every edit, deletions included, while the text need not; `filesLiveMaxOpenPerDomain` (64), the most concurrently open `files_live` rows in one domain; `filesLiveCheckpointIntervalMs` (30,000), the periodic checkpoint interval while dirty; `filesLiveIdleTtlMs` (300,000), how long an idle live row stays before the server checkpoints and closes it; and `filesLivePresenceMaxBytes` (8,192), Syncular's per-connection presence cap for live cursors; hand-written, never generated |
| `a2ui-catalog-v1.json` | the `keeper:a2ui/v1` catalog (A2UI/AD-7): its twelve components and the functions a surface may call, `inputBindings` (the property of each input component that binds the person's value, under `/draft`, never `/state`), the renderer capabilities `@a2ui/web_core` emits for v1.0 and the catalog's self-contained validation schema; generated from keeper's `src/components/a2ui/catalog-api.ts` by `bun run gen:a2ui-catalog`, never edited by hand, and checked by `bun run check:a2ui-catalog` (drift, and no `Image`, `Video`, `AudioPlayer`, `openUrl` or other entry outside the allowlist); within v1 it changes only by addition |
| `a2ui-catalog-graph-v1.json` | the `keeper:graph/v1` catalog (RJ/AD-6): every `keeper:a2ui/v1` component unchanged plus the reference components `NodeRef`, `NodeList` (at most 50 nodes, its schema's `maxItems`) and `PathTrail`, which carry only node links (`keeper://d/<domain>/node/<id>`) and no label, title or action: keeper renders their titles, kinds and paths from its replica; its own `digest` and `digests` history; generated from keeper's `src/components/a2ui/graph-catalog-api.ts` by `bun run gen:a2ui-catalog` beside the v1 file, never edited by hand, and checked by `bun run check:a2ui-catalog` (drift, the allowlist, and no component or function that opens a window, saves or reveals); within v1 it changes only by addition |
| `a2ui.vectors.json` | the A2UI surfaces' shared vectors: operation steps accepted or refused with a code and an `a2ui_` reason, in groups C3 (ids, path segments, owner tokens), C4 (bounds at and past `limits.json`), I1 (atomic batches), I4 (`send_data_model`), A11Y (`@accessibility.label`), INV1 (the closed catalog) and I2 (`/state` and `/draft`); bounds are written as `{"limit", "plus"}` over `limits.json` keys, never as numbers, except the C4 batch-bytes and state-bytes cases, whose string counts, padding and number of patches are numbers (sizes derived from several bounds at once) that `keeper-a2ui-api`'s vectors test re-derives from `limits.json`; hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-a2ui`, E01 story 2) |
| `a2ui-saved.vectors.json` | the file of a saved state of a panel, `*.panel.json` (*A2UI*, *Saved states*): one as keeper writes it (`base`), what each case changes of it, and whether the result may be drawn, why not, and whether it is another text than keeper wrote; hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-a2ui`) |
| `vocabulary.json` | the closed word sets both sides read: `efforts` (the reasoning efforts a session may name), `grantTiers` (the tiers a standing grant may cover), `roles` (the four roles a membership of a domain may carry, *Domains and the map*), `handle` (the word lists a session's handle is made of, with examples) and `personAgentKey` (examples of the person-agent key); hand-written, never generated |
| `okf-profile.json` | the `okf` profile every domain's graph starts with (story 117.1), versioned by `version`: KG1's reserved kinds and relations it starts from, every `okf:` and `keeper:` name with its `of`, where it sits, the kinds that carry it (`kinds`, a `keeper:` property bound to some) and a one-line meaning, the name grammar (`<namespace>:<name>`, each part `[a-z][a-z0-9_]*`, at most 64 bytes; `order_key` exempt), the order key's alphabet, bound, between and number rules, `okf:importance`'s range (0–100), the values of `keeper:priority`, `keeper:module`, `keeper:status`, `keeper:tag`, `keeper:written` (*Modules and priorities*) and `keeper:source_kind` (*Generated text*), the text `okf:resource` takes (*What a page says*), the bounds of `keeper:versions`, the six metadata properties of version 6 (`keeper:mime`, `keeper:created_at`, `keeper:modified_at`, `keeper:size`, `keeper:author`, `keeper:meta`; *File and node metadata*), and the names reserved for text a model writes with the rules it obeys; the profile tool applies it as `Vocabulary` nodes and records `okf:profile_version` and `okf:profile_nodes` on the domain's root `Collection`; hand-written, never generated |
| `okf-profile.vectors.json` | the profile's vectors: names accepted and refused, importance values, priority, module, status, tag, source kind, written, versions, resource, mime, timestamp, size, author and meta values, nodes and edges admitted or refused with `invalid_change` by the rules of the `keeper:` names and of `okf:resource` (`nodes[]`, `edges[]`), describe proposals admitted or refused by what they were made from (`describes[]`, *Generated text*), what the members of a folder say as a digest (`memberDigests[]`) and whether a text is stale by its source (`sources[]`, `null` where that is not known), who may set `keeper:written` (`marks.changes[]`, *Modules and priorities*) and who may take a version's name away (`versionNames.changes[]`), the names of versions 2, 3, 4 and 5 in order with the digest of their definitions (`version2`–`version5`: the SHA-256 of the canonical list of their `$definition`s, `schema.version` 2, 3, 4 or 5), `okf:extra` values a node's properties admit (`extra.admitted`, a stone's `keeper.view` among them), keys between two neighbours, insertions that re-key only the neighbours, names turned into order keys at seed time and later, and folder and document titles; hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-graph-protocol`) |
| `okf-format.vectors.json` | how a drive's Markdown page is read (*What a page says*): pages of OKF 0.1, 0.2 and 0.3 with what each says by the version its drive declares (`pages[]`), where a path leads (`paths[]`), which version a drive declares (`versions[]`) and which texts are a time (`instants[]`); hand-written, never generated, and reproduced by every reader (keeper's in `keeper-ported`, which the import uses, and `pages[]` in `keeper-core`, which reads notes) |
| `knowledge-graph.vectors.json` | the knowledge graph's shared vectors (*The knowledge graph*): its fixed vocabulary, canonical values and their digests, typed references, tag canonicalisation, query symbols, client scopes, request digests and event-operation digests, each accepted or refused with a stable code, and the schemes no address of a place in a program may have (`program_refused_schemes[]`); hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-graph-protocol` and keeper-core tests) |
| `accounts.vectors.json` | the accounts contract's shared vectors (*Domains and the map*): `GET /databases` entries, the operator's admin requests and answers, and the refusal codes with their statuses; hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-accounts-api`) |
| `object-layout.vectors.json` | the file object-store contract's shared vectors (*Objects in parts*): file and staging prefixes, content and staging keys, refused content ids, encoded user metadata, and part-size limits; hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-ports`) |
| `graph-capacity.vectors.json` | the knowledge graph's domain-capacity vectors (*Domain capacity*): event frames with their line lengths and SHA-256 digests, and histories with each step's cumulative creates, review creates, removals and export bytes and the worker's and the consumer's entity counts; hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-graph-protocol` and `keeper-graph` tests, the latter through the real exporter and worker) |
| `files.vectors.json` | the drive contract's shared vectors (*The drive*): names, folds, media types, git modes, content ids, page keys, locators, default modes, roots, narrower-or-equal, event-row checks, reserved facts and end-to-end command cases, each accepted or refused with a stable code; hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-files-api`) |
| `files.media-types.json` | the closed extension-to-media-type table (*The drive*, decision 9) both sides read, with `default` (`application/octet-stream`) and `extensions`; hand-written, never generated |
| `files-facts.json` | the extractors' data file (*What a file says about itself*, story 122.6): per extractor and version its media types by signature, budget family and closed keys with type and bound, the marker, and the bounds (sniff bytes, budgets, time, concurrency, rows a call, text and facts sizes); hand-written, never generated; a version is never edited, only added |
| `files-facts.vectors.json` | the facts contract's shared vectors: selections, overlays, facts accepted and refused, cut text values, untrusted paths, listing order and `files.record_facts` cases with every refusal code; hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-files-api`) |
| `outside-content.vectors.json` | whose text a file in `inbox` is (*Whose text in `inbox` an agent may read*): the facts of a file that is its person's own text (`base`), what each case changes of them and its answer, `own` or `outside` (`cases[]`), a saved panel `outside` by its name, what a download grant answers an agent for a file anywhere in a drive (`outside_content[]`) and how that answer is read (`grants[]`); hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-files-api`) |
| `private.vectors.json` | whether a note is marked `private` (*Marked private*): which tags are the mark (`tags[]`), and what a text says of itself, `private`, `open` or `unknown` (`texts[]`); hand-written, never generated, and reproduced by every implementation |
| `files-retention.vectors.json` | which old versions of a file may go (*Which old versions may go*): the facts of a content that is due (`base`), what each case changes of them, the setting or the time, and its answer, `kept`, `due` or `removed`, with the line of the keep list that keeps it (`cases[]`); what a file's operations tell of its versions (`histories[]`); what is left of an owner's start as the setting changes (`starts[]`); `files.start_removal` taken or refused (`start_removal[]`), the params and answers of `files.old_versions`, and what a refusal says of a removed content (`refusals[]`); hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-files-api`) |
| `files-facts.test-overlay.json` | a test-only overlay of `files-facts.json` adding the fixture extractor `test_text` (122.6-AC13); loaded by tests on both sides, never by a release build |
| `settings.vectors.json` | the settings contract's shared vectors (*Settings*): record ids and keys, who may write a record, a device record and shared configuration, the setting for old versions that a domain's documents make (`versionsLayers[]`), adoption, the `settings_owner` scope, credential-shaped values, the domain-name check and the blob rule, each accepted or refused with a stable code; hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-settings-api`) |
| `search.vectors.json` | the shared vectors of what a drive leaves out of the search (*Settings*, D-60): documents read or refused whole (`documents[]`), what is left of a folder's files and of one file by its folder, tags and size (`folders[]`, `files[]`), and which document a drive goes by (`chosen[]`); hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-settings-api`) |
| `connections.vectors.json` | the shared vectors of a drive's connections (*Settings*, *Jobs*): documents read or refused by the key at fault, a write beside the documents a drive has, the shapes of a credential, `keep_days` and outside content by a file's path, and when a run is due and late; hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-settings-api`, keeper-hq's server tests read the same file) |
| `settings.travel.json` | every settings key's travel class (`every_device`, `this_device`, `never`) and which layer file may set it, generated from the key registry in `keeper-settings-api` (`keys::tests::travel::regenerate`) and pinned by its test |
| `jobs.vectors.json` | the jobs contract's shared vectors (*Jobs*): envelopes and bound checks accepted or refused with a stable code, and command transitions over a job and its claim, including the attempt cases, a second plan, two fixture kinds and the move of an ended job to its month; hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-jobs-api`, keeper-hq's server tests after 122.2's re-pin) |
| `link.vectors.json` | the `keeper://` grammar's shared vectors (KD/AD-8): links accepted with the target each reads as (`node`, `path`, `view` with its `focus`, or `app_link` naming its family — voice with what keeper-core's `voice_link` reads, pairing, setup, OAuth, and the first segments the shell routes), links refused (`INVALID_ARGUMENT` `invalid_link`), and the builders' outputs (`node_link`, `path_link`, `view_link`); a client-only contract keeper-hq does not read; hand-written, never generated, and reproduced by every implementation (keeper's in `keeper-link-api` and the webview's `src/lib/links/keeper-link.ts`) |
| `rooms.vectors.json` | the rooms contract's shared vectors (*Rooms*, epic-rooms story 6.1, CV/AD-10): `room*` bounds matching `limits.json`, CV/AD-10 client `to_actors` addressing resolution (`addressing[]`), and server commit and `rooms.remove_member` accept/refusal cases covering every `rooms.*` refusal code (`commits[]`); hand-written, never generated, and reproduced by keeper and keeper-hq |
| `files-live.vectors.json` | the live files contract's shared vectors (*Live files*, epic-rooms story 6.1, CV/AD-12): `filesLive*` bounds matching `limits.json` (512 KiB cap), and accept/refusal cases covering `files.live_open`, CRDT-only sparse edits, role fences (reader, agent, lost role), metadata immutability, `files.live_checkpoint` (including outside-change merge without conflict copy), `files.live_close`, and every `files_live.*` refusal code (`cases[]`); hand-written, never generated, and reproduced by keeper and keeper-hq |

Everything generated comes from `@syncular/typegen` 0.97.0 (Apache-2.0), pinned in keeper's
`package.json`, with `naming: "preserve"`: every surface uses the SQL column names.

```sh
bun run gen:syncular          # regenerate after changing the manifest, a migration or a query
bun run check:syncular        # part of `bun run check`: fails on an invalid schema or stale output
bun run check:syncular:live   # against a real Postgres, below
```

## Changing the contract

A migration that has been deployed is immutable: a change is a new `NNNN_name/up.sql` and a new
`schemaVersions` entry. Tables are added; columns are appended and nullable. A server upgrades
first and serves the previous version beside the new one through syncular's schema window; a
client rebootstraps on its own schema bump. Removing or renaming a column, changing a type or a
primary key is a new table, not an edit. A table's scope patterns are the exception, from
Syncular 0.69 on: changing them is an edit, made only at a schema-version bump (a new migration
directory, which may carry no DDL at all), because Syncular re-keys a table whose scope patterns
differ between two versions for each version's clients. A reference column never crosses scope
patterns: the referencing table and the referenced one keep the same patterns (§6.11).

Subscriptions are **units** (Syncular's wire 4): a template in `syncular.json` names one value per
scope variable and no table, and the unit it makes covers every table that declares all of its
variables. A window is a variable's, not a table's.

### Schema 5 release prerequisite

The server must adopt this contract, migrate `session_drives.tick_ids`, and serve schema 4
alongside schema 5 before a schema-5 keeper ships. The schema-4 projection omits the new column;
old clients continue to read and write `drives` and `updated_at_ms`.

For a schema-4 write, the server must also invalidate the stored `tick_ids` in the **same row
transaction**, including on an untick. An omitted column must not preserve an earlier identity
map. The client's `at == updated_at_ms` check rejects a stale map when the timestamp changes,
but timestamps are not grant identities: two writes can use the same millisecond, or an old
device's clock can repeat it. Clearing the map makes every legacy tick unacknowledged until a
schema-5 client explicitly acknowledges it. Contract adoption, version-window projection and
legacy-write invalidation need keeper-hq verification; client-only checks do not establish them.

### Schema 6 release prerequisite

Schema 6 adds the knowledge-graph tables and nothing else. The server adopts it, serves schemas 3
through 5 beside it with the graph tables omitted from their projections (and schema 4's
`tick_ids` invalidation unchanged), and starts with the graph disabled until it enforces the
graph rules below; only then may a schema-6 keeper ship. A server that has migrated to schema 6
is never rolled back to a binary that predates it.

### Schema 7 release prerequisite

Schema 7 adds `kg_contents` and two indexes (`kg_contents_owner`, `kg_edges_from_active`) and
nothing else; 0006 is unchanged. The server serves schemas 3 through 6 beside it with
`kg_contents` omitted. A keeper whose graph worker reads projection version 2 ships with or
before the server release that first accepts a content operation or a reserved `$` member: a
version-1 worker answers `unsupported_version` (fails closed) on such an event until it is
upgraded.

### Schema 8 release prerequisite

Schema 8 (`0008_knowledge_graph_review`) adds `kg_proposals`, `kg_reviews` and the bounded
owner read index `kg_contents_owner_id`, and nothing else; 0006 and 0007 are unchanged. The
server serves schemas 3 through 7 beside it with `kg_proposals` and `kg_reviews` omitted (and
`kg_contents` below 7, as before). A keeper whose graph worker reads projection version 3 ships
with or before the server release that first accepts a review or a reversal event: a version-2
worker refuses a `review` operation (fails closed) until it is upgraded.

### Schema 9 release prerequisite: the Syncular 0.97 move (wire 4)

Schema 9 (`0009_knowledge_graph_history`, story 115.6) changes no table, column or index. It moves
the graph's ledger — `kg_events`, `kg_event_ops`, `kg_head`, `kg_reviews` — from `kg_graph` to a new
variable, `kg_history`, with the same value (the domain's name) from the same `graph` column; the
state (`kg_nodes`, `kg_edges`, `kg_tags`, `kg_node_tags`, `kg_contents`) stays under `kg_graph`.
`kg_head` sits under `kg_history` only, not under both: it references `kg_events`, and the code
generator refuses a reference whose parent has other scope patterns (a reference never crosses
an authorization boundary). So a reader that holds only the state has no head; one that needs
the graph's freshness subscribes to `kg_history` for it. The server grants `kg_history` wherever
it grants `kg_graph`; a replica holds the ledger only when it subscribes the ledger's unit. The
server serves schemas 3 through 8 beside 9 with the ledger under `kg_graph` as before.

The same release moves keeper, keeper-hq and every agent replica to Syncular 0.97.0, which speaks
wire 4 only and refuses a wire-3 (0.32.1) client with `sync.invalid_request`. So the order is one
window: the server and the agent containers move first, then the keeper build is published and
installed on every device; no keeper build containing this contract is published before the
server has moved. A device not yet updated is refused until it updates. The contract's migrations
lock is format 3 (`syncular migrations upgrade-lock`); 0001–0008 and their hashes are unchanged.
On its first open the new client upgrades a 0.32.1 replica in place: it drops the old subscription
table and re-registers the units the device asks for, which then bootstrap again.

Under 0.97 the server answers `sync.commit_expired` for a commit resent below the watermark it
acknowledged, after it pruned that commit's result. The client journals the commit rejected and
drops it from the outbox; keeper shows it as a refusal with that code — the commit may well have
been applied — and does not reset the client id, although the server's error recommends
`resetClientId`.

### Schema 10 release prerequisite

Schema 10 (`0010_files`, story 116.1) adds the six drive tables (`files_entries`,
`files_entry_sources`, `files_events`, `files_event_ops`, `files_head`, `files_receipts`) and five
scope variables (`files_drive`, `files_domain`, `files_page`, `files_client`, `files_sources`). It
changes no existing table, column, index or scope variable; migrations `0001` through `0009` and
their hashes are byte-identical to schema 9. A server must serve schema 10 before a keeper build
carrying it is published; older clients keep their schema window and continue to sync against a
server serving schema 10 alongside schema 9.

### Schema 11 release prerequisite: settings

Schema 11 (`0011_settings`, story 121.1) adds three tables and changes none: `settings_values` and
`settings_devices` under a new variable, `settings_owner`, and `config_values` under `dir`. Number
10 is held by story 116.1; when it lands first the two are rebased in order and nothing in 0011
changes. The server serves the earlier schemas beside 11 with the three tables omitted, and grants
`settings_owner` (*Settings*) before a schema-11 keeper writes a record; until it enforces every
rule of *Settings* it refuses every write of the three tables.

### Schema 12 release prerequisite

Schema 12 (`0012_jobs`, story 122.1) adds `jobs`, `job_claims` and `job_capabilities` and nothing
else; earlier migrations are unchanged. The server serves older schemas beside it with these three
tables omitted, and refuses every `jobs.*` command until it enforces 122.2's fences, raw row writes
to the three tables refused, service writes included. The number 12 is provisional while `0010`
(116.1) and `0011` (121.1) are unmerged; the coordinator assigns the final one.

### Schema 13 release prerequisite

Schema 13 (`0013_knowledge_graph_file_refs`, story 116.5) adds `kg_file_refs` under `kg_graph` and
changes nothing else; migrations `0001` through `0012` and their hashes are byte-identical to
schema 12. The server serves older schemas beside it with `kg_file_refs` omitted, and refuses every
raw write of the table until it writes rows in the graph command's own commit (keeper-hq's commit
check admitting its upsert and delete).

### Schema 14 release prerequisite

Schema 14 (`0014_files_review`, story 116.6) adds the three drive review tables
(`files_proposals`, `files_proposal_reviewers`, `files_reviews`) and two scope variables
(`files_proposal`, `files_reviewer`). It changes no existing table, column, index or scope variable;
migrations `0001` through `0013` are unchanged. The server serves earlier schemas beside 14 with
these three tables omitted.

### Schema 15 release prerequisite

Schema 15 (`0015_files_facts`, story 122.6) adds `files_facts` under a new variable, `files_facts`
(column `facts_key`), and changes nothing else; migrations `0001` through `0014` are unchanged and
no column is added to `files_entries`. The server serves earlier schemas beside 15 with the table
omitted, refuses every raw write of it (service writes included), writes it only through
`files.record_facts` (*What a file says about itself*), and grants `files_facts` = `<domain>` to a
person at `reader` or above before a schema-15 keeper asks for that unit.

### Schema 16 release prerequisite

Schema 16 (`0016_knowledge_graph_reviewers`, coordinator gate `kg1-side:reviewer-proposal-list`,
RG C-03, before story 117.4) adds `kg_proposal_reviewers` under a new variable, `kg_reviewer`
(column `reviewer_actor`), and the read `graph.proposals`; it changes nothing else: migrations
`0001` through `0015` are unchanged and no column of `kg_proposals` changes. The server serves
earlier schemas beside 16 with the table omitted, refuses every raw write of it (V19), and before it
serves schema 16 at all back-fills one row per enumerated reviewer of every stored revision, with
that revision's status, in one transaction (*Proposals and decisions*): a device that bootstraps
`kgReviewer` never sees a partial inbox.

### Schema 17 release prerequisite

Schema 17 (`0017_files_agent_writes`, story 120.2) appends three nullable columns to `approvals` —
`kind`, `release_sources` and `outcome` — and adds the approval state `refused`; migrations `0001`
through `0016` are unchanged. The server serves earlier schemas beside 17 with the columns omitted.
Before it serves 17 it stops accepting the `applied` control row and V8's device consumption of a
`drive_write` approval (both removed here), and it accepts an agent's `drive_write` only through
*An agent's write* below: from then on no device carries out an agent's write.

### Schema 18 release prerequisite

Schema 18 (`0018_knowledge_graph_generated`, story 117.3) appends one nullable column
`generated_by` to `kg_contents`; migrations `0001` through `0017` are unchanged. The server serves
earlier schemas beside 18 with the column omitted. A keeper build before this contract refuses a
walk page whose row carries `generated` (the walk row stays strict), so no describe proposal is
approved on a domain until every installed client carries this contract.

### Schema 19 release prerequisite

Schema 19 (`0019_a2ui`, E04 story 1) adds `a2ui_surfaces`, `a2ui_snapshots`, `a2ui_deltas` and
`a2ui_actions` under a new variable, `a2ui_owner` (column `owner_actor`), and the subscription
`a2uiOwn`; it changes nothing else: migrations `0001` through `0018` are unchanged. The server
serves earlier schemas beside 19 with the four tables omitted, grants `a2ui_owner` (*A2UI*) before
a schema-19 keeper writes a row, and refuses every write of the four tables until it enforces
*A2UI*'s checks (keeper-hq's validator, E04 story 2).

### Schema 20 release prerequisite

Schema 20 (`0020_rooms_and_live_files`, epic-rooms story 6.1, CV/AD-10, CV/AD-12, CV/AD-15) adds
`rooms`, `room_members`, `room_messages` and `files_live` (whose `crdt` column has type `crdt`,
`crdtType: "yjs-doc"`), four scope variables (`room`, `room_member`, `room_page`, `files_live`),
four subscription templates (`room`, `roomMemberships`, `roomPage`, `filesLive`) and five queries
(`memberRooms`, `fileRooms`, `roomMembers`, `roomPage`, `filesLiveRow`); it changes nothing else:
migrations `0001` through `0019` and their hashes are byte-identical to schema 19. The server
upgrades first, serves schemas 3 through 19 beside 20 through Syncular's schema window with the
four new tables omitted from older projections (so clients that do not know schema 20 continue to
pull and push uninterrupted), registers `@syncular/crdt-yjs` 0.97.0 (Apache-2.0) as the `yjs-doc`
merger on `crdtMergers` before admitting `files_live`, and refuses every write to the four tables
until it enforces *Rooms* (story 6.2) and *Live files* (story 6.5).

### Release prerequisite of the kind `program`

The kind `program` of `$locator` (graph-modules E07 S3, D-79) changes no schema: no migration, no
column and no query. A keeper build before this contract takes an event whose node carries it for
corrupt: the copy of that domain's graph its queries read stays as it was and gets old, a device with
no copy yet never gets one, and it refuses that node and every walk page that holds it. So no such
node is written in a domain until every installed client of that domain carries this contract. The
server refuses the kind (`invalid_change`) in every domain whose switch is not on, the switch is off
by default, and it says in the domain's entry of `GET /databases` where it is on
(`program_locators`, *Domains and the map*).

## Settings

A person's settings are rows of their personal domain (D-26, D-27; story 121.1), and a domain's
shared configuration is rows of that domain. `keeper-settings-api` is keeper's copy of the rules;
`settings.vectors.json` pins them for both sides and `settings.travel.json` is the key registry's
travel data, generated from the key registry (`keeper-settings-api`) and never edited by hand.

- **Scope.** `settings_values` and `settings_devices` are under `settings_owner:{settings_owner}`
  on `owner_actor`, never `actor`: an agent holds the `actor` of every person it serves. The server
  resolves `settings_owner` to `[self]` for a person in their own personal domain, to nothing for a
  person anywhere else, refuses it to an agent instance or a tool (`settings.scope_refused`), and
  keeps it out of its own client's wildcard grant. A client subscribes with `settingsOwn`.
- **Records.** `id` is `<device>/<key>`: `*` for the person's record, which any of the person's own
  device clients writes, or a `device_id`, written only by the client its `settings_devices` row is
  bound to. A key is a registry key (a preference), `pin:<registry key>` (an account pin: under `*`
  the account's `keeper.toml`, under a device its `keeper.<device>.toml`, each allowed only where
  the registry's layer rule lets that file set the key), `offer:drive:…`, `offer:provider:…` or
  `offer:matrix:…` (person only), or `roles:drive:…` (a drive's roles on one device). A key in the
  never-leaves class is refused (`settings.never_leaves`), one this contract does not know is
  refused (`settings.unknown_key`), and a key outside its class is refused (`settings.wrong_class`):
  an every-device key travels in `*`, a this-device key in the device's own records.
- **No secret travels.** A credential-shaped value is refused (`settings.credential_value`), and a
  credential choice (`sync.credential_source.…`, `bots.provider_credential_source.…`) records only
  `account`, `own` or `none`, inline: such a key's value as a `value_blob` is refused
  (`settings.credential_value`), since the server cannot read a blob at commit.
- **Bounds.** A `value` longer than `limits.json`'s `settingValueMaxBytes` is refused
  (`settings.value_too_large`); it is `value_blob` instead, uploaded under the generic upload grant
  within `attachmentMaxBytes` (`settings.blob_too_large` above it) and read through the generic
  download route by the owning person's own device clients only; anyone else gets the answer an
  absent blob gets.
- **The device record (D-27).** The server binds a `settings_devices` row to the client that
  creates it (`client_id`). Only that client writes the row and its device's records
  (`settings.not_this_device`), and a raw write never changes `client_id`
  (`settings.binding_changed`). An adoption moves the binding to a new client of the same person
  when the claim's fingerprint, class and platform match the record, or, for a record with no
  fingerprint, when it is untouched for 30 days (`settings.adoption_refused` otherwise); the name
  follows the claimant, and the earlier client loses its write. The host name a client reports is
  never consulted. "Restored once" is `account.<id>.restored` in the install's own table.
- **Shared configuration.** `config_values` in the `makidrive` domain is written only on the
  operator's admin path — never by a device credential, the domain owner's included, an agent, a
  tool or the server's own client (`config.writer_refused`). In any other domain the admin path or
  a person holding `owner` there writes it, the home documents below excepted. Its keys are
  `/`-separated lowercase segments (`config.malformed`); the setting seeds are `template/keeper.toml`, `template/settings.toml`,
  `template/class/<class>.toml` and `template/settings/<class>.toml`, each one file's text. A key
  or value naming a domain is refused (`config.names_domain`).
- **Home documents.** `keeper/channels.toml`, `keeper/features.toml` and `drive/card.toml`
  (`homeKeys`) are what keeper's Home reads. In a personal or group domain a person writes or
  removes one only while they are a current member there, with any role or none
  (`config.writer_refused` otherwise), and the operator has delegated that document of that domain to
  them (*Domains and the map*; `config.not_delegated` otherwise). The domain's owner needs a
  delegation too; the admin path needs none. A delegation admits no other key, and nothing in the
  general domain. Withdrawing one, or a member leaving, keeps what they published.
- **Left out of the search (D-60).** `drive/search.toml` says of what in a drive a search makes less, on the
  devices and on the server. `keeper-settings-api::search` reads it and `search.vectors.json` pins it.

  ```toml
  version = 1

  [words]                           # not found by their words; a file's name still is
  exclude = ["files/scans"]

  [meaning]                         # found by their words, and by no meaning: no vector is made
  exclude = ["files/code", "tag:life/health"]
  max_mb = 16                       # a larger file has none; 1 to 1024
  ```

  - **`temp` and `99-temp` at the top of a drive have nothing made of what is in them**: no words, no passage, no
    vector, no description, and not a file's name. The two folders keep their own names. No document changes that,
    and naming them says nothing. A folder of that name deeper down is like any other.
  - **Left out of `words`** is found by its name alone: the title on the map and the file's name. Its description,
    its properties and its tags are not found either, since a tag may be the very thing a line leaves out.
  - **A line** is a folder of the drive, by its plain path and compared by the fold of its names, or `tag:` and a
    tag in any spelling, compared by its canonical text. Either stands for all below it. A tag leaves out the
    files that have it, not what lies in a folder that has it.
  - What `words` leaves out, `meaning` leaves out too. Of several lines the one that leaves least counts. A list
    has at most 256 lines of at most 512 bytes. All but `version` may be absent: no list leaves nothing out, and
    `max_mb` is then 16, of 1,048,576 bytes each. The size is of `meaning` alone, and a file as large as it says
    still has its meaning read.
  - A server's describe job describes nothing that a line of either list leaves out.
  - **Which document.** The drive's own wins whole over the general domain's, whose document is the default; with
    neither only `temp` is left out.
  - **A list that is missing or broken is never read as empty.** A document with an unknown key, a line that is
    none or another `version` is refused whole, since a misspelt `exclude` must not look as if it counted. Then,
    and while a document cannot be read or has not come yet, the general one does not stand in for the drive's
    own: whoever has gone by a list keeps to the last one, and whoever never has gives nothing to a model.
  - A change takes away what was made before at the next pass. No other drive's document is read but the general
    domain's, and nothing here says who may read a file. The document's writer is that of every other key. One
    that cannot be followed may stand there all the same, so every reader judges it.
- **Old versions (D-76).** `drive/versions.toml` says how long the drives of a domain keep old versions
  (*Which old versions may go*). It is stored as text and is no home document: its writer is that of every
  other key, so the domain's owner needs no delegation. It has exactly three keys, `version` 1, `keep_days` 0,
  30, 90, 180 or 365, and `scope` `media` or `all`; any other key, value or version, and a key left out, is
  refused `config.malformed`, after every other check. Taking the document away is judged as the write of an
  empty text, and passes. `keeper-settings-api::versions` reads it, and `configWrites[]` pins every refusal.

- **Connections (D-56).** `connections/<name>.toml` says what one folder of the drive follows outside
  keeper, how often, and which one machine, the `runner`, brings it: `version`, `provider`, `account`,
  `secret`, `include`, `branch`, `direction`, `every`, `runner`, `target`, `keep_days` and `trusted`.
  `keeper-settings-api::connections` reads it and `connections.vectors.json` pins every key. Any other
  key is refused, so is a value shaped like a credential under any key (`secret` is a reference,
  `op://<vault>/<item>`, which a `github` document never has), and so is a second document with a `target` the drive's other documents have,
  names compared by their fold. The server judges a write by these rules after its own and refuses it
  `config.malformed`; a refusal names the key, never the value. A runner's credential holds no `dir`
  value, so it reads them at `GET <mount>/connections`, answered `{"connections": [{"name", "document",
  "revision"}]}`, `document` being the text as stored; any other credential gets there what an unknown
  route answers. `keep_days` is the days a replaced version under `target` stays that the runner brought
  (0 keeps all; for `github` 7 when absent, else the drive's own rule), the deepest `target` deciding;
  what a person or an agent wrote there goes by the drive's own rule (*Which old versions may go*). A runner
  signs in as a tool identity of the kind `connection`, which is made as one and stays one: no identity of
  another kind is turned into a runner, since what it wrote before would count as brought. And a
  file under a `target` whose document does not say `trusted = true` is outside content.

On a revision conflict the syncing device writes its pending value again over the newer one, so
per key the write the server accepts last wins: still "last to sync" (D-26).

### Model sets

Model sets are rows of `0011`'s `config_values` in the `makidrive` domain (story 121.3, DF/AD-16;
no schema change), pinned in `settings.vectors.json` (`modelKeys`, `modelVersions`, `modelSets`,
`modelUploads`, `modelWrites`, `configBlobReads`).

- **Keys and values.** `models/<version>/<path>` holds one file: value `{"size", "sha256"}` and
  `value_blob` with `blobId` `sha256:<sha256>` and `byteLength` `size`. `models/<version>` is the
  manifest: value `{"models_toml", "file_count"}`, inline (within `settingValueMaxBytes`, no
  `value_blob`). `models.active` is the active version id as a JSON string, no `value_blob`.
  `<version>` is 64-character lowercase hex sha256; `<path>` is `/`-separated `[A-Za-z0-9._-]`
  segments, none empty, none starting with `.`, and not `models.toml` (keys at most 256 bytes;
  `modelKeys`). The generic `config_values` write refuses `models.active` and `models/…`
  (`config.malformed`).
- **Version id.** Lowercase hex sha256 of `keeper-models-v1\n`, then `<path>\t<size>\t<sha256>\n`
  per file sorted by path bytes, an empty line, and `models.toml`'s bytes (`modelVersions`,
  `modelSets`).
- **Publication and sealing.** Every write is on the operator's admin path in the general domain
  only (`config.writer_refused` for every device credential, the owner's included, and for any
  other domain). Upload each file under an admin-path grant bound to `size` and `sha256` in one
  presigned `PUT` within `modelFileMaxBytes` (`config.model_too_large`; `modelUploads`), write the
  file rows, then write the manifest (refused `config.model_incomplete` until every file row is
  present and hashes to `<version>`), then write `models.active` last (refused
  `config.model_incomplete` for a version without its manifest; `modelWrites`). A key or
  `models.toml` naming a domain is refused (`config.names_domain`). Version rows are never
  rewritten and no file row is added after the manifest (`config.model_sealed`); only
  `models.active` moves.
- **Check order.** A set is checked whole before its first upload (`modelSets`): paths and
  digests well formed with no path twice, then the manifest value within `settingValueMaxBytes`,
  then every file row's key (`models/<v>/<path>`) within the 256-byte key bound, for every file
  before any upload (`config.malformed`), then no key and no `models.toml` naming a domain
  (`config.names_domain`), then no file above `modelFileMaxBytes` (`config.model_too_large`).
  Each row write is checked in
  this order, first failure wins: writer and domain (`config.writer_refused`); key grammar
  (`config.malformed`); the key naming a domain (`config.names_domain`); the value and blob shape
  (`config.malformed`; for a file row then `config.model_too_large`; for a manifest then
  `models.toml` naming a domain, `config.names_domain`); then sealing and completeness. The
  manifest bound measures the value as compact JSON (no whitespace, `"` and `\` and control
  characters escaped, other characters unescaped) in UTF-8 bytes.
- **Blob reads.** Reading `config_values.value_blob` through the generic download route is granted
  to a person who is a member of the row's domain; anyone else (non-member person, agent, tool,
  service) gets the absent-blob answer (`configBlobReads`). Model blobs live in the conversation
  key space, never the files module's (DF/AD-8).

## Domains and the map

A domain is one audience: a database of this contract, its schema, its drive and its graph, named
alike. Each has a kind — `general` (the organisation's one general domain, `makidrive`),
`personal` (one person's) or `group` (a group's) — and each person is a member of some of them,
with one of `vocabulary.json`'s `roles` — `reader`, `editor`, `reviewer`, `owner` — or none. The
same four roles name a person's standing in every module of a domain; what each admits is that
module's rule. `keeper-accounts-api` is keeper's copy of these types (story 114.2).

**The map is server-only.** Which domains exist, who is in each and with which role, which home
documents are delegated to whom, which agents serve whom and which sign-in subject is which person
are the server's own tables in the general domain's schema. They are not a table of this contract, a scope or a replica's: no row of them
reaches any device or agent instance. They change only on the operator's admin path, whose one
client is the operator's tool and whose one guard is the operator's token; a device credential —
an owner's included —, an agent instance, the service client and the import token change nothing
there, by any route, a Syncular commit or a command included. Every accepted change is an event of
the map's history attributed to the operator, written in the request's own transaction.

**What a person sees of a domain they are not in: nothing.** The owner's answer: "Co członek
widzi z domeny, do której nie należy: nic" — not its name, not that it exists. So:

- `GET /databases` lists only the domains the credential opens. Each entry is `name`, `mount`,
  `kind`, `display_name`, and, when they exist, `replaced_repository` (the git repository the
  domain replaced, told only to its members), `graph_root` (the id of the domain's root
  `Collection`, the node carrying `okf:profile_version`), `files_writes` (`shadow` | `open`, the
  domain's file-write record), `delegated_keys` (the home documents delegated to the person whose
  device asks, never another member's; absent for none), `program_locators` (`true` where the
  domain takes a `$locator` of the kind `program`, *Reserved members*, else absent) and
  `saved_panels_outside` (`true` where the server answers the text of a saved panel, *Saved
  states*, to every agent as outside content; else absent, and then no client saves a panel to that
  domain's drive). A client reads any other value of the last two as absent and keeps the entry. It ignores an entry field it does not
  know, and skips an entry whose `kind` or `files_writes` is a value it does not know, reading the others: a kind
  added later hides that one domain from an older client, never the whole body. `kind` and
  `display_name` are required, so a body from a server older than story 114.2 does not parse; a
  client of story 114.5 or later does not support that server.
- No row, scope value, refusal, agent profile or ticked drive names a domain to someone who is not
  in it, and nothing lists the domains that exist.
- A domain the credential does not open and a name that is no domain get one answer, byte for byte
  apart from the date, on every route under the name and on the realtime upgrade: today's 401 for
  a mount the token does not open — Syncular's own on its routes, `{"error":
  "sync.auth_required"}` on the upgrade and the server's own routes.
- The general domain's directory carries `actors` and no `clients`: every person is in it, and
  `clients` would show each the others' devices.

A map-dependent admission — a graph command or scope, a first enrolment, a pairing redemption —
waits while no map has been applied since the server started (`starting`), while the map is being
applied (`reconciling`), after it failed to apply (`failed`) or when it was restored older than the
last applied one (`stale_restore`), and is refused meanwhile with `hq.map_closed`; conversations
and their attachments do not wait. Only `open` admits: a reader takes a barrier state it does not
know as closed. `hq.map_closed` is answered with 503 on an HTTP route — a first enrolment, a
pairing redemption; for a graph command it is a commit refusal with no HTTP status. The admin
route's own refusal while the map cannot be read stays `hq.admin.map_unreadable`.
`accounts.vectors.json` lists every code the accounts contract adds.

**The operator's admin path.** Every change is one request `{request_id, expected_revision,
command, confirm?}`; its fields are closed, and `hq.admin.malformed` answers one that does not
parse. The server checks the request id first: the first request it applies binds the id to the
request's digest, the SHA-256 of the RFC 8785 (JCS) bytes of the request as the contract
serialises it after parsing — every required field present, `serving_agents` and `accept` among
them (`[]` for none), an optional field without a value absent and never `null`. An optional
request field given as `null` is refused `hq.admin.malformed`, because the canonical form never
has `null`. `expected_revision`, and every integer in this contract, stays within ±(2^53−1), the
integers JCS and a JavaScript reader hold exactly; the server refuses a request carrying a larger
one `hq.admin.malformed`. The same id and digest again gets the recorded answer with no second
effect, and the same id with another digest is refused `hq.admin.request_reused`. Only then does
it check the revision, so a retry after a lost answer gets the recorded answer, not a stale
revision: a request whose `expected_revision` is not the map's revision is refused
`hq.admin.stale_revision`. The revision is the `seq` of the map's last history event, 0 before the
first, and `seq` is one sequence for the whole map, not one per domain. An answer of
`confirmation_required`, `unreconciled` or a refusal applies nothing and binds nothing.

**An agent's graph capability** in a domain is written by `set_agent_grant {domain, agent_id,
capability, expires_at_ms?}`, which replaces any earlier one, and withdrawn by
`remove_agent_grant {domain, agent_id}`, which needs no agent of that id to exist any more (stories
114.3, 114.6). Neither names the general domain: one that does is refused `hq.admin.malformed` at
parse, since no agent holds anything there. `set_agent_grant` names an agent of the credential
file (`hq.admin.unknown_person` otherwise), and both name a domain the map lists
(`hq.admin.unknown_domain` otherwise).
An agent's id is no person's: `add_person` under it is `hq.admin.person_exists`, and a
`set_membership` naming it `hq.admin.unknown_person`.
The capability is the graph's grammar, stored as given — an optional member absent stays absent,
none is ever `null` — and anything the grammar does not admit is `hq.admin.malformed`: `classes`
(up to 6 distinct of `capability_classes`: `read`, `content`, `vocabulary`, `guidance_body`,
`guidance_scope`, `reverse_own`; none only beside a non-empty `files`, with `allowedKinds` and
both root lists empty, `profile` and `rootModes` absent and `domainWideContent` absent or `false` — a files-only
grant, which gives no graph change, so no graph event's grant basis cites it), `allowedKinds`
(distinct reserved kinds, never `Vocabulary`, empty without a write class), `collectionRoots`
(content or `reverse_own` only) and `guidanceRoots` (needed by, and only with, a guidance class) —
each at most 256 distinct node ids of at most 128 bytes with no control character, `/` or `:` —
and `domainWideContent?` (a boolean, `true` only with `content`; `content` needs it or a
collection root). `profile?` admits only literal `true` and requires the `vocabulary` class.
The server checks the holder's credential kind on issuance and reload: only a tool of kind
`okf-profile` may hold the flag. Neither that kind, the actor id nor `vocabulary` implies the
flag. Without it a grant gives no authority to define reserved names or write `okf:profile_version`
or `okf:profile_nodes`; with it, all ordinary class, kind and root checks still apply.
Two members ride beside them, each non-empty when given. `rootModes?` maps a
collection root to the mode its `content`-class changes land by, one of `grant_modes` (`ask`,
`propose`, `apply`); a key that is not a collection root is refused. These modes are an agent
instance's: in an agent instance's grant a root not named is `ask`, and guidance, vocabulary and
what `domainWideContent` alone covers stay `ask`. A tool has no mode per root: its change inside
its whole grant, whichever class covers it, lands `apply`; whether a grant's holder is a tool or
an agent instance is the credential file's, not the capability's, so the server applies this
rule and the grammar cannot. `files?` is the file part, a list of `{roots, classes, mode}`, every
member required and none other: `roots` the directory entry ids it covers and `classes` the file
classes, each a non-empty list of distinct non-empty strings, and `mode` a non-empty string; the
words its `classes` and `mode` may hold are the files module's, so the contract carries them as
given.
Which modes the server lets the operator store is the server's rule, not a parse. The list answer
carries `agent_grants` only when a grant exists: each `{domain, agent_id, issuer, revision,
expires_at_ms?, capability}`, the capability as the request gave it and read with the same
grammar, so a member this contract does not have fails the reader rather than being dropped.

**A delegation of a home document** names one person, one domain and one of `home_documents`, and
admits that person's write of that document there (*Settings*). `set_settings_delegation {domain,
actor_id, key}` writes it and `remove_settings_delegation {domain, actor_id, key}` withdraws it.
One naming the general domain or any other key is refused `hq.admin.malformed` at parse. Both name a
domain the map lists (`hq.admin.unknown_domain`) and a person of the map (`hq.admin.unknown_person`),
and `set_settings_delegation` a current member of the domain (`hq.admin.not_a_member`). A
delegation gives no access: it admits nothing once the membership has ended or expired. It ends with
the membership: `remove_membership` removes the person's delegations in the domain, and a
`set_membership` over an expired membership starts without any. Delegations are rows of the map, so
no row of this contract holds one and a person's device learns only their own, in `delegated_keys`.
The list answer carries `settings_delegations` only when one exists: each `{domain, actor_id, key,
issuer, revision, granted_at_ms}`.

## Scopes

A scope variable is one dimension a row is authorised along; a client requests values, the server
grants the values its actor may hold, and a row reaches a client only when every variable the
client requested matches. No variable is ever granted as `'*'` on these tables: a subscription may
request a single variable alone, so a wildcard would be a public read of every table declaring it.

| variable | value | granted to a person | granted to an agent instance | tables |
| --- | --- | --- | --- | --- |
| `dir` | the name of the database the server serves | when the person belongs to it | when the instance subscribes to it | `actors`, `clients`, `agent_profiles` |
| `session` | a session id | the sessions the actor is a member of, and the next 16 unused ids of each of the actor's clients | the same | `sessions`, `session_members`, `claims`, `session_tool_switches`, `session_settings`, `session_drives`, `turn_chunks`, `attachments` |
| `member` | an actor id | itself | itself | `session_members` |
| `page` | a page key | for each granted session, the months from its creation to now | the same | `messages` |
| `trace` | a page key | as `page`, only for sessions where the person's membership has `reads_trace` | as `page`, for the sessions the agent is a member of | `reasoning`, `tool_calls`, `approvals` |
| `actor` | an actor id | itself | itself | `instance_prefs` |
| `agent` | an agent's actor id | the agents of this database that serve the person | itself | `agent_memory` |
| `family` | a family name | the families of this database that serve the person | its own family | `agent_memory` |
| `person_agent` | a person-agent key (*Ids*) | the key of (itself, agent) for each agent of this database that serves the person | the key of (person, itself) for each person of this database it serves | `standing_grants` |
| `kg_graph` | the name of the database (its graph's domain) | only under an explicit graph-read policy for that database; membership alone grants none | only under an explicit graph-read policy for the instance; reaching a session's model takes an admitted context as well | `kg_nodes`, `kg_edges`, `kg_tags`, `kg_node_tags`, `kg_contents` (the state; schema 9) |
| `kg_history` | the name of the database (its graph's domain) | as `kg_graph` | as `kg_graph` | `kg_events`, `kg_event_ops`, `kg_head`, `kg_reviews` (the ledger; schema 9; through schema 8 these were under `kg_graph`) |
| `kg_client` | a client scope (*Ids*) | its own (actor, client) | its own (actor, client) | `kg_receipts` |
| `kg_proposal` | a proposer's actor id | itself | itself | `kg_proposals` |
| `kg_reviewer` | a reviewer's actor id | itself | never (no value) | `kg_proposal_reviewers` (schema 16; a propose's or decide's own push writes other actors' values, *The reviewer's inbox and list*) |
| `files_drive` | `<domain>/<drive>` (`drive_key`) | every live drive of a domain where the person holds `reader` or above (never `'*'`, never from membership alone; a device holds a whole drive or none) | the drives of a domain covering the instance's file capability roots (and tools with a file class) | `files_entries` (schema 10) |
| `files_domain` | the name of the database (its drive's domain) | when the person holds `reader` or above in the domain | when the instance or tool holds a file class in the domain | `files_head` (schema 10) |
| `files_page` | `<domain>/<yyyy-mm>` (UTC month of `recorded_at_ms`), `<domain>/logs/<yyyy-mm>` (the reserved drive's events, story 121.2) or `<domain>/import` | as `files_domain`; the `logs` months only to the domain's own person (`domain_person`) | as `files_domain`, never the `logs` months | `files_events`, `files_event_ops` (schema 10), `files_reviews` (schema 14) |
| `files_client` | a client scope (*Ids*) | its own (actor, client) | its own (actor, client) | `files_receipts` (schema 10) |
| `files_sources` | the name of the database (its drive's domain) | never, whatever the role | agent instances and tools with a file class in the domain | `files_entry_sources` (schema 10; written by the server from 120.2) |
| `files_proposal` | a proposer's actor id | itself | itself | `files_proposals` (schema 14) |
| `files_reviewer` | a reviewer's actor id | itself | never (no value) | `files_proposal_reviewers` (schema 14) |
| `jobs_page` | `<domain>/open` or `<domain>/<yyyy-mm>` (*Jobs*) | as the domain's job-read policy grants (membership of the domain) | when the instance serves the domain | `jobs`, `job_claims` (schema 12) |
| `jobs_nodes` | the domain's name | as `jobs_page` | as `jobs_page` | `job_capabilities` (schema 12) |
| `a2ui_owner` | an actor id | itself | never (no value) | `a2ui_surfaces`, `a2ui_snapshots`, `a2ui_deltas`, `a2ui_actions` (schema 19) |
| `room` | a room id (`<clientId>.<n>`) | the rooms the person is currently a member of, plus the next `roomUnusedIdsWindow` (16) unused room ids of each of the person's device clients | the rooms the agent is currently a member of (never unused ids; never tools) | `rooms`, `room_members` (schema 20) |
| `room_member` | an actor id | itself | itself (never tools) | `room_members` (schema 20) |
| `room_page` | `<room_id>/<yyyy-mm>` | for each room the person is currently a member of, every UTC month from the room's creation month through the server's current UTC month; plus for each pre-granted unused room id, the server's current and immediately preceding UTC months | for each room the agent is currently a member of, every UTC month from the room's creation month through the server's current UTC month (never tools) | `room_messages` (schema 20) |
| `files_live` | `<domain>/<entry_id>` (`live_key`) | the `live_key` of every currently open `files_live` row in the domain when the person holds `reader` or above (never `'*'`, never from membership alone) | never (no value; agents and tools never read or write `files_live`) | `files_live` (schema 20) |

A member who is not a reader receives a session's messages and its streamed text, and never its
reasoning, tool calls (with their arguments and results) or approvals: those live only under
`trace`. `turn_chunks` carry text only.

A `person_agent` value names one person and one agent, and no other pair has it, so a person
reads only the standing grants they wrote, and an agent instance only those written about its own
agent: neither reads a grant another person wrote about the same agent, or one the same person
wrote about another agent.

## Ids

Every id a client creates can be minted offline:

- a session id is `<clientId>.<n>`, `n` a decimal integer the client counts up; the server grants
  each client its next 16 unused ids, so a device creates a session and its first message in one
  commit without a round trip;
- a row of `messages`, `turn_chunks`, `reasoning`, `tool_calls`, `approvals`, `attachments`,
  `agent_memory` or `standing_grants`, and a turn id, is a ULID;
- a row there is at most one of is keyed by what it belongs to: `session_members.id` is
  `<session_id>/<actor_id>`, `instance_prefs.id` is `<person_actor>/<agent_actor>`, `claims`,
  `session_tool_switches`, `session_settings` and `session_drives` are keyed by `session_id`,
  `agent_profiles.id` is the instance's client id;
- `actors` and `clients` are written by the server's own service client, never by a device;
- an actor id never contains `/` or `:`, so `<session_id>/<actor_id>` and every key below split
  one way only; a server refuses a directory naming such an actor;
- a **person-agent key** (`standing_grants.person_agent_key`, the `person_agent` scope) is
  `<n>:<person_actor>/<agent_actor>`, `n` the number of UTF-8 bytes of `person_actor` in decimal
  without leading zeros: `6:tgorka/nixi`. The length decides where the person ends, so two
  different (person, agent) pairs never share a key, whatever the ids hold; `vocabulary.json`'s
  `personAgentKey.examples` holds keys every implementation must reproduce.
- a **client scope** (`kg_receipts.client_scope`, the `kg_client` scope) is
  `<a>:<actor_id><c>:<client_id>`, `a` and `c` the number of UTF-8 bytes of each id in decimal:
  `6:tgorka8:device-1`. As with the person-agent key, the lengths decide where each id ends;
  `knowledge-graph.vectors.json`'s `client_scopes` holds values every implementation must
  reproduce.

## Page keys

A row of `messages`, `reasoning`, `tool_calls` or `approvals` carries `page_key` =
`<session_id>/<yyyy-mm>`, the UTC month of its `created_at_ms`. A long session is therefore
windowed by month: a client subscribes its newest month or months and widens month by month,
and no month of an archived session is subscribed (its session-scoped rows still sync under
`session`). The month lives inside the value, never as a variable of its own, because a variable
may be requested alone and a month variable would read across sessions.

The server refuses any other value: a `page_key` whose session is not the row's `session_id`, or
whose month is not the month of the row's `created_at_ms`, or lies before the session's creation
month or after the server's current month. It refuses any change to `page_key` too (syncular
refuses a changed scope column on its own, SPEC §3.4), and to `created_at_ms`.

## `sessionPage`

`sessionPage(pageKey, beforeMs, beforeId, pageSize)` returns one month of one session's messages
older than the cursor `(created_at_ms, id)`, newest first, at most `pageSize` rows and never more
than 10,000; the first page passes `(9007199254740991, '')`, each next page the last row's
`(created_at_ms, id)`. It is the read-only path for an archived session: a server registers it as
a scoped remote query with `maxRows` 10,000, which checks that the caller holds the page key under
`page` before it runs; a client that holds the month reads its replica with the same query. Its
SQL is the subset SQLite and Postgres both run.

The other queries are the reads a client's windows answer: `pageReasoning`, `pageToolCalls`,
`pageApprovals` (one month of trace rows), `turnChunks` (the committed text of a turn still
streaming), `sessionAttachments` and `memberSessions` (the session list of one actor).

## Tables

Every row carries `author_actor` and `author_client`: the actor and the client of the commit that
last wrote it. Times are UTC milliseconds since the epoch.

- **`actors`** — a person or an agent: `kind` (`person` | `agent`), `display_name`, `family` (an
  agent's family; an agent outside a family is a family of one), `dir`.
- **`clients`** — a device or an agent instance: `actor_id`, `kind` (`device` | `instance`), `name`,
  `host` (the machine an instance runs on; the one a device named when it paired, or null),
  `created_at_ms`, `revoked_at_ms`, `dir`. No credential, token hash or push target: those stay in
  the server's own tables, outside every scope, because a synced row reaches every client of its
  scope.
- **`agent_profiles`** — what an agent instance says about itself: `actor_id`, `name`,
  `description`, `avatar_blob`, `definition_hash`, `image_digest`, `started_at_ms`, `dir`, `tools`
  (schema 3: a JSON array of the tool names the instance offers — its definition's tools less
  those its container withholds — written when it starts; absent until an instance says, and a
  client then offers no tool switch), and from schema 4 what a person may pick for a session of
  it: `models` (a JSON array of model ids, its definition's ceiling) and `default_model` (the one
  it uses when nobody picked), `efforts` (a JSON array of the reasoning efforts it can send, each
  one of `vocabulary.json`'s `efforts`) and `default_effort` (the one it sends when nobody picked;
  absent when it sends none), and `drives` (a JSON array of the drive names it can read: its
  definition's ceiling less what its container does not mount, and that everyone who reads this
  database may read). Each is absent until an instance says, and a client then offers no picker
  for it. A row stored before a reader joined is narrowed by the server's own client when who reads
  the database, or a drive it names, changes, before the new reader's first pull; a replica that
  pulled the old row keeps it until its next pull.
- **`sessions`** — `title`, `status`, `agent_actor`, `created_by_actor`, `created_by_client`,
  `preferred_client` (the instance the person asked for), `parent_session` (a delegated child's
  parent), `invite` (a JSON array of actor ids), `archived`, `heard_until` (the claim holder's mark
  of where the person stopped hearing a spoken answer: a JSON object naming the message, the
  character offset, the sentence and the reason), `created_at_ms`, `last_activity_ms`, `trust`
  (schema 2: absent or `trusted`, or `untrusted` once the session has read outside content — a web
  search, a fetched page, an MCP server's answer — D-34; it never goes back).
- **`session_members`** — `session_id`, `actor_id`, `role` (`owner` | `person` | `agent`),
  `reads_trace`, `added_by_actor`, `added_at_ms`, `read_until` (the `created_at_ms` of the newest
  message this member has read).
- **`claims`** — the one row naming the instance that answers a session: `holder_actor`,
  `holder_client`, `epoch`, `renewed_at_ms`, `released`.
- **`session_tool_switches`** — one row per session: `tools_off`, a JSON array of the tool names a
  person switched off for it, and `updated_at_ms`. There is no column that switches a tool on.
- **`session_settings`** (schema 4) — one row per session: `model` and `effort`, what a person
  picked for the session's next turns, each absent for the agent's default, and `updated_at_ms`.
  The pick holds from the next turn until it is changed; a model the agent no longer offers falls
  back to its default, and the answer's `metadata` says so.
- **`session_drives`** (schema 4) — one row per session: `drives`, a JSON array of the drive names
  a person ticked for the session's agent to use, and `updated_at_ms`. No row, or an empty array,
  is no drive: none is ticked until a person ticks it. It can only name drives the agent offers
  (`agent_profiles.drives`). A tick lets the agent read the drive and ask to change it; every
  change is still judged by the agent's file mode and, in `ask`, approved call by call (*An
  agent's write*). When who reads the database,
  or a ticked drive, changes, the server's own client unticks every drive that no longer passes
  V17's audience rule — the name and its tick id leave the row, the other ticks keep theirs —
  before a new reader's first pull.
  From schema 5, `tick_ids` (nullable JSON) names the identity of each tick:
  `{"at": <this row's updated_at_ms>, "drives": {<drive>: <ULID>}}`. A schema-5 client writes it in
  every write of the row: a fresh ULID for each drive it ticks anew, the same id for each drive it
  leaves ticked, none for a drive it unticks, and `at` equal to the `updated_at_ms` it writes. A map
  whose `at` is not the row's `updated_at_ms` (a schema-4 client rewrote the row and left it
  behind), or a ticked drive it does not name, is a tick with no identity. A person's device warns
  of a tick (R-HQ-79) until it has shown that tick's warning there, so a tick with no identity
  warns; a client may give it one, as the person, by rewriting the row. A schema-4 client never
  receives `tick_ids`. Its writes must invalidate the stored map as described above; preserving
  it is unsafe even when the timestamp guard usually detects it.
- **`turn_chunks`** — the committed text of a streaming answer: `session_id`, `turn_id`, `seq`,
  `text`; deleted when the turn's message is written.
- **`attachments`** — `session_id`, `message_id`, `blob_ref` (a syncular blob: canonical BlobRef JSON
  `{blobId, byteLength, mediaType?, name?}` in that key order), `name`, `mime`, `size` (bytes, at
  most `attachmentMaxBytes` from `limits.json`), `created_at_ms`. A client uploads the blob
  (`PUT /<database>/blobs/<blobId>`) before it commits the row, and commits the message and its
  `attachments` rows in one commit.
- **`messages`** — `session_id`, `page_key`, `turn_id` (an agent's answer), `role` (`person` |
  `agent`), `body`, `body_blob` (a body too large to ride inline), `metadata` (JSON: model,
  usage, `ttft_ms`, `duration_ms`, finish reason). An agent's question to the person is an agent
  message whose `metadata` holds `"kind": "ask"` and, when it offers answers, `"options"` (an
  array of strings); the person answers with an ordinary person message, and the ask is open until
  one is written after it. One more shape of `metadata` (schema 17 removed the `applied` control
  row, a device's word on a `drive_write` it carried out, and V18 with it):
  - **`focus`** — `{"focus": {"drive", "path", "heading", "line"}}` on an ordinary person message
    sent from the Notes Assistant: what the person was looking at when they sent it — the drive
    and the drive-relative `path` of the open note (at most 1,024 bytes), the caret's 1-based
    `line` (1 to 2³²−1) and the `heading` it sits under (at most 200 characters) or `null`. It has
    no `kind`, so the message starts a turn as any other.
- **`reasoning`** — `session_id`, `page_key`, `turn_id`, `seq`, `compacted` (true on the one row
  that replaces a turn's chunks after compaction), `text`.
- **`tool_calls`** — `session_id`, `page_key`, `turn_id`, `name`, `args` (JSON), `status`,
  `result`, `result_blob`, `started_at_ms`, `ended_at_ms`. A `drive_write` call's `args` are the
  change the agent asks to make in a drive's own domain, and its approval binds them (V8, *An
  agent's write*).
- **`approvals`** — `session_id`, `page_key`, `tool_call_id`, `tier`, `binding_digest`, `summary`,
  `approvers` (a JSON array of actor ids), `state` (`pending` | `approved` | `denied` | `consumed`
  | `expired` | `refused`), `decided_by_actor`, `decided_by_client`, `consumed_by_client`,
  `expires_at_ms`, `grant_id` (schema 4: the standing grant that decided an approval born
  `approved`; absent on every approval a person decides), and from schema 17 `kind` (absent, or
  `release`), `release_sources` (the domains a release lets leave, a JSON array ascending and
  distinct, present exactly when `kind` is `release`) and `outcome` (what the server recorded of a
  `drive_write` approval's use, absent until known): `kind` and `release_sources` are written once,
  at insert, as `binding_digest` is. `refused` and `outcome` belong to `drive_write` approvals only.
- **`instance_prefs`** — one person's choice of instance for one agent: `person_actor`,
  `agent_actor`, `default_client`, `fallback` (a JSON array of client ids, in order),
  `updated_at_ms`.
- **`agent_memory`** — `agent_actor`, `family`, `kind` (`user` | `memory` | `journal` | `proposal`
  | `family`), `text`, `source_session`, `created_at_ms`. Every row carries both scope values. A
  client requests the two independently, because a subscription matches every variable it
  requests: `agentMemoryOwn` (`agent` alone) receives one agent's rows, and `agentMemoryFamily`
  (`family` alone) receives every row of a family, its peers' included. A subscription requesting
  both would receive only the rows of that agent in that family.
- **`standing_grants`** (schema 4) — one person's "always allow" for one agent:
  `person_agent_key` (the person-agent key of the two, *Ids*), `person_actor`, `agent_actor`,
  `session_id` (absent: a standing grant, for every session of this database the two share; set:
  "This session only", the grant applies in that one session and nowhere else), `tool` (a tool
  name as `tool_calls.name` records it), `args_match` (the argument scope, below), `max_tier` (the
  highest tier it covers, one of `vocabulary.json`'s `grantTiers`), `expires_at_ms` (absent: until
  revoked), `revoked_at_ms`, `granted_by_client` (the device it was granted from), `created_at_ms`.
  It stands in for that person's decision on a later approval of the same agent, tool and
  argument scope, in a session of this database, under V8 below; every use is still its own
  approval row, with its own digest, consumed once. `args_match` is a JSON object: for `run`,
  `{"program": …}` with the program as the call landed it (its `argv[0]`), and optionally
  `"arg"`, its first argument; for every other tool, `{}`. A grant never covers a call that
  writes a drive (*V15*).

Declared references, enforced by the server at commit: `clients` and `agent_profiles` need their
actor; `claims`, `session_tool_switches`, `session_settings`, `session_drives`, `turn_chunks` and
`attachments` need their session and go with it; an approval needs its tool call.

## Session handles

A session's handle is a name a person can say, such as `noble-hedgehog`: two words drawn from
`vocabulary.json`'s `handle` lists by the SHA-256 of the session id's UTF-8 bytes. Bytes 0–1 and
2–3 of the digest, each read as a big-endian unsigned 16-bit number modulo its list's length, pick
the adjective and the noun, joined by `-`. `handle.examples` holds session ids with the handle
each must give, so every implementation can check itself. A handle is display only: it is a pure
function of the id, never a key, a scope value or a lookup path, and two sessions may share one,
which a client tells apart by the session number. With 64 words in each list there are 4,096
handles, so sharing is expected (even odds at about 75 sessions in one database); the session
number is what keeps them apart.

## The live answer

An answer being written reaches its viewers by two paths that keep no order between them. The
instance holding the claim commits its text as `turn_chunks` — seq 0 an empty anchor written
before the turn starts, then each committed piece under the next seq — and publishes what it has
not committed yet as presence: `{turn, from_seq, text, tool}` on `session:{session_id}` (`tool`
the name of the tool being called, or null) and, for readers only, `{turn, from_seq, reasoning}`
on `trace:{page_key}` of the month the turn opened in. A tail's `from_seq` is the seq its text will
be committed under. The reasoning commits as `reasoning` rows from seq 1, compacted at the end into
one row (`compacted`, seq 0) holding all of it. The turn ends in one commit: the agent's `messages`
row (`turn_id` the turn), every `turn_chunks` row of the turn deleted; the documents are cleared
after.

**The viewer rule.** A viewer renders a turn that is still being written as the turn's
`turn_chunks` contiguous from seq 0, followed by the latest `text` it has seen on
`session:{session_id}` whose `from_seq` is the seq after the last of them; it keeps the latest tail
for each `from_seq` — through a presence leave — until that seq's chunk arrives, and replaces both
with the agent's `messages` row for the turn (`turn_id`) once it holds it. The reasoning follows
the same rule from seq 1, and the compacted row replaces it. A tail that runs ahead of the chunks is
buffered until they arrive, so what a viewer shows only grows, and is always a prefix of the
answer.

## What the server enforces

A row validator sees the commit's actor; the whole-commit validator also sees its client and
every operation of the commit. These rules hold against a client that does not follow them. A
validator is the server's own code and appears in no generated file, so this list is the
contract. "The service client" is the server writing on its own behalf; "the registry" is the
server's own list of people, agents and the databases of each, and of who may read each drive. A
rule broken refuses the whole commit.

1. **V1 — authorship.** `author_actor` is the commit's actor and `author_client` is the commit's
   client, on every row written. The one exception is the server's own: a files command that moves
   an entry to another drive first moves the stored row, its `drive_key` alone changed and its last
   author with it, and in the same commit writes the row in the mover's name. No client can send
   that row. The server also refuses a commit whose client is not the client the caller's credential
   was issued to.
2. **V2 — the directory.** `actors` and `clients` are written only by the service client. An
   `agent_profiles` row is written only by the instance it describes: its `id` is the commit's
   client and its `actor_id` the commit's actor. Its `models`, `efforts` and `drives` are each
   absent or a JSON array of distinct non-empty strings, every effort one of `vocabulary.json`'s
   `efforts`; `default_model` is absent or one of `models`, and `default_effort` absent or one of
   `efforts`. Every drive in `drives` is one everyone who reads this database may read; a row that
   names another is refused (`hq.profile.drive_audience`). The one exception: the service client
   may rewrite a stored row's `drives` to remove a name that no longer passes this rule, and
   change nothing else.
3. **V3 — sessions.** A new session's id starts with the commit's client id followed by `.`.
   `agent_actor`, `created_by_actor`, `created_by_client` and `parent_session` never change. A
   session is inserted only by a person, or by an instance of an agent the registry lets start work;
   an instance of any other agent inserts only a child session whose `parent_session` is a session
   of this database the agent is a member of. `invite` is changed only by the session's owner (the
   person whose `session_members` row has role `owner`), compared as a set of actor ids. An invited
   member or an agent instance that changes it is refused (`hq.v3.owner_only`). An instance that
   inserts a delegated child may invite only people who are members of its parent session, and a
   session an instance opens at the top level invites no one.
4. **V4 — membership.** A client inserts only its own actor's `session_members` row, and only in
   the commit that inserts the session. Every other membership row is written by the service
   client: the agent the session names, and each actor that an owner's change of `invite` newly
   names. Someone who left or was removed comes back only when the owner invites them again;
   staying in an `invite` they were already in does not bring them back. Another member's row is
   deleted only by the owner, through `remove_member`. A member leaves by deleting its own row, and
   the server then takes it out of `invite`; the owner's own row is not deleted
   (`hq.v3.owner_cannot_leave`). `reads_trace` is turned on for a person only by the
   session's owner. A member may change only its own `read_until`.
5. **V5 — page keys.** As *Page keys* above.
6. **V6 — one writer per answer.** `turn_chunks`, `reasoning`, `tool_calls`, agent `messages`, new
   `approvals` and `sessions.heard_until` are written only by the client holding the session's
   claim.
7. **V7 — claims.** `holder_actor` is the session's agent. A change of holder increases `epoch` by
   exactly one, and an update carries the version it read, so a second taker conflicts instead of
   overwriting.
8. **V8 — approvals.** `pending` becomes `approved` or `denied` only by an actor named in
   `approvers`, never by an agent, with `decided_by_actor` and `decided_by_client` the commit's,
   and only by a person or owner member of the session whose `reads_trace` holds in the commit's
   candidate state — a removed or withdrawn reader is refused `hq.v8.not_reader`;
   `approved` becomes `consumed` only by the claim holder, with `consumed_by_client` the commit's —
   except an approval of a `drive_write` call, whose outcome only the server's own client writes
   (*An agent's write*): `consumed` with `outcome` `accepted`, or `refused` with `outcome`
   `refused`, each copied from the target domain's use record and refused when it differs from
   it. The target's acceptance wins over the session's clock: the server's own client moves such
   an approval to `consumed` or `refused` from `approved` and also from `expired` (a holder marked
   it expired while the target committed its use), and from no other state. A holder marks such an
   approval `expired` only from `pending` or `approved` and only while the target has no use record
   for it, and never marks it `consumed` or `refused`; anything else is refused. A decision on a
   tier-4 approval comes only from a client whose host is not the claim holder's host. A
   consumption carries the version it read, so a second
   consumer conflicts. An approval of a `drive_write` call is `T3`, its drive is ticked for the
   session when it is made, and its `approvers` are the people `files.authority` names for its
   target; the server checks the decider's role in the target again when the target accepts the
   change. A row of `kind` `release` is refused at insert unless its `release_sources` are exactly
   the server's own answer for the call and someone may release it (*Releases*).
   A new approval is `pending`, with no decision and no `grant_id`, unless it is born `approved`
   by a standing grant: then its `grant_id` names a `standing_grants` row of this database which,
   in the commit's candidate state, is not revoked and not expired by the server's clock; whose
   `agent_actor` is the session's agent; whose `person_actor` is named in `approvers` and is a
   person or owner member of the session whose `reads_trace` holds; whose `session_id` is absent
   or is the approval's session, which is then open and not archived; whose `tool` is the
   approval's tool call's `name` and whose `args_match` holds of that call's `args`; and whose
   `max_tier` is not below the approval's `tier`. The tier is one of `grantTiers`, never `T4`, the
   session is not `untrusted`, and the call writes no drive: a grant never decides a drive write,
   whatever its tier, the session's trust or the spelling of its tool's name. Its `decided_by_actor` is the grant's `person_actor`, its `decided_by_client`
   the grant's `granted_by_client`, and it is consumed as any approved row is. `grant_id` never
   changes.
9. **V9 — preferences.** `instance_prefs.person_actor` is the commit's actor.
10. **V10 — memory.** An agent instance writes only rows whose `agent_actor` is its actor and
    whose `family` is its family, and only `journal`, `proposal` and `family` entries; `user` and
    `memory` entries change only by a person or by the server's consolidation; an agent's `user`
    entries hold at most 1,375 characters together and its `memory` entries at most 2,200, counted
    as Unicode scalar values plus a three-character separator between each two entries.
11. **V11 — one database.** Every actor a session names — `agent_actor`, each member's `actor_id`,
    each `invite` entry — is an actor of this database's directory, and a `parent_session` is a
    session of this database. Nothing in one database names an actor or a row of another.
12. **V12 — tool switches.** `session_tool_switches` is written only by a person who is a member of
    the session (role `owner` or `person`); its session is a session of this database and never
    changes. The row can only name tools switched off, so no write can offer a tool the agent's
    definition or its container withholds.
13. **V13 — trust.** `sessions.trust` is absent, `trusted` or `untrusted`, and only rises: a write
    that lowers it is refused. It is raised only by the client holding the session's claim or by a
    person who is a member of the session.
14. V14 is not a client's rule: a server's own import of older records uses the number.
15. **V15 — standing grants.** `standing_grants` is written only by a person, never by an agent:
    `person_actor` is the commit's actor, `agent_actor` an agent of this database that serves
    them, and `person_agent_key` the person-agent key of the two. A grant is inserted with
    `granted_by_client` the commit's client, no `revoked_at_ms`, a `created_at_ms` the server's
    clock accepts, an `expires_at_ms` absent or later, a `max_tier` among `grantTiers`, and an
    `args_match` of the tool's shape (*Tables* above). Its `tool` is one the server knows writes no
    drive — an allow-list of tools, never a refusal of names — and never `delegate`: a grant never
    covers a drive write, whatever its tier, the session's trust or how its tool's name is
    spelled. A `session_id` names a session of this database, open and not archived, whose
    `agent_actor` is the grant's agent and in which the grant's person is a person or owner member.
    After that the one change is its revocation: its person sets `revoked_at_ms`, once, from any of
    their devices, and nothing else moves — `session_id` never changes. A session-bound grant ends
    with its session: when the session is archived or deleted the server revokes it
    (`revoked_at_ms`), so a session archived and brought back does not bring the grant back. A grant is never deleted, so every approval that names one
    can still be read beside it. No write widens a grant: a wider one is a new grant.
16. **V16 — session settings.** `session_settings` is written only by a person who is a member of
    the session (role `owner` or `person`), never by an agent; its session is a session of this
    database and never changes. `model` is absent or one of the `models` an `agent_profiles` row
    of the session's agent offers; `effort` is absent or one of `vocabulary.json`'s `efforts` and
    one of the `efforts` such a row offers.
17. **V17 — session drives.** `session_drives` is written only by a person who is a member of the
    session (role `owner` or `person`), never by an agent; its session is a session of this
    database and never changes. `drives` is a JSON array of distinct drive names, each one an
    `agent_profiles` row of the session's agent offers, and each readable by every person of this
    database: a drive is ticked in a database only when everyone who reads that database may read
    the drive. The one exception: the service client removes a drive that no longer passes this
    rule. In the same write it removes that drive's id from `tick_ids.drives`, keeps every
    remaining drive's id, and sets `updated_at_ms` and `tick_ids.at` to one new value, so the
    remaining ticks keep their identity; it changes nothing else.
18. V18 is retired (schema 17): the `applied` control row it governed is gone, because no device
    carries out an agent's write any more. A server refuses a person message whose
    `metadata.kind` is `applied`.
19. **V19 — the knowledge graph.** The `kg_*` tables are written only inside the server's own
    graph commands (*The knowledge graph*): a commit from any client, the service client
    included, that writes one of them is refused, and so is a graph command's commit that breaks
    the rules of that section. A graph row's `graph` is the database's name, a receipt's
    `client_scope` the client scope of the request's actor and client.

A server that does not enforce one of these rules yet refuses every write the rule governs: a
table it does not serve under its rule is written by nobody, and an approval naming a grant is
refused while grants are.

An attachment's `size` is at most `limits.json`'s `attachmentMaxBytes` (26,214,400) bytes, and so is
its blob; its message is in the same session. A client refuses a larger file before it uploads
anything, and the server refuses it again: the blob at the first byte past the bound
(`blob.too_large`), the row by its `size` (`hq.attachment_size`).

## Commands

Registered commands go to `POST /<database>/operations` with `kind: "command"` (REMOTE §3).
`params` is a JSON object with camelCase keys. Each command belongs only to the session's owner, on
the database the session lives in, and lands as one ordinary commit authored by the calling client.
A refusal answers `kind: "error"` with `code: "operation.forbidden"`. Params that are not
`{ sessionId, actorId }` strings and an `expectedAddedAtMs` integer answer
`operation.invalid_request` for `remove_member`, and `operation.forbidden` for `grant_trace` and
`revoke_trace`.

Each command names the membership it acts on: `expectedAddedAtMs` is the member's `added_at_ms`
as the caller shows it, which the server stamps later for every new membership of a person in a
session than for any before it, so no two memberships share one. Inside the command's
transaction, a member whose membership now has another `added_at_ms` (removed and invited again
since) is refused with `message: "hq.member.changed"`, and so is a member with none for
`grant_trace` and `revoke_trace`; nothing is written. A command never lands on a membership
nobody decided about.

- `grant_trace` `{ sessionId, actorId, expectedAddedAtMs }` — turns `reads_trace` on for a person
  member (D-34). The trace reaches their replicas after the scope refresh.
- `revoke_trace` `{ sessionId, actorId, expectedAddedAtMs }` — turns it off. Their replicas evict
  the trace.
- `remove_member` `{ sessionId, actorId, expectedAddedAtMs }` — takes a person member out of
  `invite` and deletes their `session_members` row in one commit. Their replicas drop the session
  and its rows, except their own writes still in the outbox. A refusal names why in `message`:
  `hq.remove_member.not_owner` (the caller is not the session's owner person on this database),
  `hq.remove_member.self` (the owner themself), `hq.remove_member.not_member` (the actor is not a
  member), `hq.remove_member.agent` (an agent member, including the session's own agent) or
  `hq.member.changed`. `grant_trace` and `revoke_trace` refuse without a reason, except
  `hq.member.changed`.

A command sent again under a `requestId` the server already applied is answered from its record,
before the member or the membership is looked at: `status: "cached"` with the first answer's
`results` and `commitSeq`, never a second commit. A client whose answer was lost — or arrived
unreadable, which says nothing about whether the command ran — asks again under the same
`requestId` and the same params, and treats `cached` as the end of that request: it ran before, and
the replica's next sync shows where things stand. It never follows a replayed answer with a
request of its own; a new decision is a person's new action, under a new `requestId`, about the
membership shown then. Only an answer it can read (applied, cached, rejected, or an `error`)
settles the request. keeper asks again under the same id only about the same membership: one whose
`added_at_ms`, `added_by_actor` and `role` (immutable, V4) are unchanged.

## The knowledge graph

Each database holds one graph (its domain); nothing in one database's graph names a node of
another's. The graph is written only through registered graph commands, never by a row write or a
query, and a database whose operator has not given an actor a graph role gives that actor no
graph at all. This section is the shape both sides share; `knowledge-graph.vectors.json` pins
every rule in it that a client and a server compute, and `keeper-graph-protocol` is keeper's
implementation of them.

**Requests.** A graph command's `params` is the envelope
`{"version": 1, "request_id": <ULID>, "context_id": <ULID> | null, "payload": {…}}` and nothing
else. A `version` other than 1 is refused `unsupported_version` before anything else is read. A
person's device sends `context_id: null`; an agent sends the context the server issued and
admitted it under. A tool identity (story 114.6) is no third kind of sender: it acts inside a run
session the server makes for it in the tool's own domain, whose only member is the tool, and
sends the context the server issued it there, under every rule of an agent's context. The
request's digest is the SHA-256 of the canonical bytes of
`{"version", "descriptor", "context_id", "payload"}`, `descriptor` the command's id
(`graph.<name>`); the actor, client, database and `request_id` are where it is looked up, not
part of it. A request id once bound to a digest is bound for good: the same id with another
digest is refused `idempotency_mismatch`.

**Values.** JSON with one number type: finite, at most 9,007,199,254,740,991 in magnitude, with
`1` and `1.0` one value and `-0` the value `0`; a larger exact integer is a string. No duplicate
key, ill-formed Unicode, NaN or infinity. Canonical bytes are RFC 8785 (JCS). Properties are an
object of at most 64 KiB canonical bytes, nested at most 8 deep; their keys never name a
structural field (below) and never start with `$`, except the typed reference
`{"$ref": {"entity_type": "node" | "content", "id": <ULID>, "revision": <decimal> | null}}`
(`resource_revision` and `blob` are reserved and refused until storage implements them).

**Vocabulary.** The reserved node kinds are `Concept`, `Collection`, `Resource`, `Tag`,
`Guidance` and `Vocabulary`; the reserved relationship types `HAS_TAG`, `contains`,
`guidance_scope` and `sources`.
A tag is a `kg_tags` row and a tag membership a `kg_node_tags` row, so `Tag` and `HAS_TAG` are
never a node's kind or an edge's type; they are how a query sees tags. Any other kind or type is
a custom name, `<namespace>:<name>`, which can therefore never spell a reserved one. A node's
structural fields are `id`, `kind`, `title`, `description`, `description_source_id`,
`lifecycle`, `lifecycle_revision`, `revision` and `merged_into_id`; an edge's `id`, `from_id`,
`to_id`, `type`, `lifecycle` and `revision`; a tag's `id` and `text`. The assertion names
`generated_at`, `observed_at`, `verified_at`, `verified_by`, `stale_after` and `status` are
reserved: no property may use them (`vocabulary.assertion_fields` in the vectors). A tag's
`text` is the canonical form keeper's tag policy gives (`tags` in the vectors). In the query
profile `KG-Cypher/1` a reserved name is its own symbol, and a custom kind, relationship type or
property is `K_`, `R_` or `P_` followed by the lowercase hex of its UTF-8 bytes; a `$`-prefixed
name never is. The kinds of a `$locator` are a closed set as well (*Reserved members*).

**Reserved members** (story 111.1). A node's `properties` may hold, at the top level only, three
members each with its own closed shape (`node_properties[]` and `locators[]` in the vectors);
an edge's never does, and no member is a query symbol:

- `$definition` — required on a `Vocabulary` node and refused on every other kind:
  `{defines: <namespace>:<name>, of: kind|relation|property, status: active|deprecated,
  schema?, index_hints?, extensions?}`. A definition is versioned by its node's revision;
  deprecation is metadata only (entities of a deprecated kind stay readable and writable); its
  `schema` and `index_hints` are stored data, never executed; unknown `extensions` are kept
  byte-exact. No uniqueness rule holds across definitions.
- `$assertion` — exactly `{generated_at, observed_at, verified_at, verified_by, stale_after,
  status}`: times are integer ms or null, `status` `unverified` or `verified`, and
  `verified_at`/`verified_by` are set exactly when `verified`. A written one is always
  `unverified`: only `verify_assertion` verifies (*Changes*). From projection version 2 the six
  fields are structural keys of a node binding (null when absent).
- `$locator` — a `Resource` only: `{kind: internal|git|s3|relational|https|ssh_fs|local_fs|program,
  management: managed|external, locator, selector, version, format, capabilities?,
  credential_ref?, extensions?}`. `locator`, `selector` and `credential_ref` are admitted only
  when they match an allowlist grammar (the `locator` of a `program` has its own, below);
  everything else is refused before anything is stored.
  A **URL** (the text holds `://` or starts with `//`) is printable ASCII, its scheme one of
  `https`, `git`, `ssh`, `sftp`, `s3`, `postgres`, `postgresql`, `file` (any case), its
  authority exactly `host[:port]` (no `@` at all, no `%`; a host of unreserved characters or a
  bracketed IPv6 literal; empty only for `file`), its query and fragment free of `@`, and every
  `&`/`;` query or fragment key, decoded once, of unreserved characters and, ASCII-folded, neither
  a credential parameter (`token`, `access_token`, `password`, `secret`, `sig`, `signature`, the
  four `x-amz-*`/`x-goog-*` signatures, `pwd`, `passwd`, `sslpassword`) nor named like a
  credential. Otherwise a text holding `=` is a **libpq keyword DSN**, tokenised as libpq does
  (spaces around `=`, quoted values, backslash escapes) but stricter: printable ASCII, keys only
  `host`, `hostaddr`, `port`, `dbname`, `user`, `passfile`, `sslmode`, `application_name` (exact,
  no repeats), a space or the end after every value (libpq also takes a key straight after a
  closing quote), and unescaped values of unreserved characters, `/`, `:`, `+`, `,` and spaces.
  Anything else is a **plain reference** (`/srv/a.md`, `host:/srv/notes`, `keeper:drive/notes`):
  unreserved characters, `/`, `:`, `+`, `,`, and no `//`, so a path with a space or non-ASCII is
  refused. Any object key named like a credential is refused too. `scripts/check-locator-parsers.py`
  holds every `locators[]` vector to libpq's `PQconninfoParse` and Node's `URL`: an admitted vector
  yields no credential in either, and each pinned bypass vector does. `credential_ref` is an
  opaque handle that grants nothing, `capabilities` are observations, and no resolver is
  implemented. An envelope is read through `graph.get_node`, never queried.

  The kind **`program`** (graph-modules E07 S3, D-79) is the address of a place in a program on the
  reader's device, a note of another notes program or a line in an editor:
  `obsidian://open?vault=a&file=b`, `vscode://file/srv/a.rs:10`, `zotero:select/items/1`. Its
  `management` is `external` and it has no `credential_ref`. Its `locator` is `<scheme>:` and 1 to
  2,048 bytes of printable ASCII without a space, `"`, `'`, `\` or `@`; what an address has of
  those is written as an escape (`%20`, `%22`, `%27`, `%5C`, `%40`). The scheme is 2 to 32 characters
  of `a-z`, `0-9`, `+`, `-` and `.` and begins with a letter. It is lowercase and holds no escape, so a
  scheme has one spelling, and it is none of `program_refused_schemes` in the vectors: those that
  run or show their own text, those of the web, of keeper and of the system, and those of the other
  kinds, `files` and `keeper` of an `internal` text among them. The rule on the keys of a query
  holds for the whole text: for every `&`/`;` part of the query and of the fragment, and before them
  for every part between `/`, `&` and `;` that holds a `=` itself, not as `%3D`. The fragment holds no
  `#`. What stands before the query is also decoded once and split at `/`, and no part of it has a
  `:` with an `@` after it, so a password cannot come in as an escape (`ab://me:pw%40h/`); a `%40`
  without that is a character like any other. A `%` that starts no escape stands for itself. The
  other seven kinds, the `selector` of every kind and `okf:resource` keep the three grammars above
  and their closed list of schemes. A domain takes the kind only where the server says so (*Release
  prerequisite of the kind `program`*), and nothing but a person ever opens such an address.

**Tables.** Ids are ULIDs; revisions and graph sequences are decimal strings the server assigns.

- **`kg_events`** — one accepted change: `graph_seq` (1, 2, … per graph), `descriptor`,
  `request_id`, `request_digest`, `actor_id` and `client_id` of the request, `origin_class`
  (`human` | `agent`, from the credential and context, never from the payload; a tool's event is
  `agent`, told apart by its own `actor_id`, so a client of an older build reads it), `origin_actor`
  (the person an agent acted for, or null), `origin_chain` (JSON, or null: the delegation chain
  from that person to the acting context, server-derived from canonical parent sessions),
  `context_id`, `approval_basis` (JSON, or null),
  `reverses_event_id`, `event_time_ms` (the source's time, or null), `recorded_at_ms`, `op_count`
  and `delta_digest`. Never changed or deleted.
- **`kg_event_ops`** — its operations, `id` `<event_id>/<ordinal>`: `ordinal` (0 to
  `op_count` − 1), `entity_type` (`node` | `edge` | `tag` | `node_tag` | `content`; `review` is
  reserved), `entity_id`, `operation` (`create` | `update` | `archive` | `unarchive` | `remove`,
  the last only of a `node_tag`), `before_revision`, `after_revision`, `before_value`,
  `after_value`. An event's `delta_digest` is the SHA-256 of the canonical bytes of the array of
  its operations in ordinal order, each an object of exactly those eight members (absent as
  `null`). At most 128 operations, 128 KiB per operation and 2 MiB per event.
- **`kg_head`** — one row, `id` the database's name: `graph_seq` and `event_id` of the newest
  event.
- **`kg_nodes`** — `kind`, `title`, `description`, `description_source_id`, `properties`,
  `lifecycle` (`active` | `archived`), `merged_into_id`, `revision`, `lifecycle_revision`,
  `created_event_id`, `updated_event_id`.
- **`kg_edges`** — `from_id`, `to_id`, `type`, `properties`, `lifecycle`, `revision`,
  `created_event_id`, `updated_event_id`.
- **`kg_tags`** — `text` (unique in its graph), `label` (a display label, or null), `revision`,
  `created_event_id`, `updated_event_id`.
- **`kg_node_tags`** — `node_id`, `tag_id`, `created_event_id`; the one graph row ever deleted,
  by a `remove` operation.
- **`kg_contents`** (schema 7) — `owner_node_id` (fixed for good), `revision`, `body`,
  `generated_by` (schema 18), `created_event_id`, `updated_event_id`. A content has no lifecycle:
  its owner node's governs it. `generated_by` is `okf.describe` on the content an approved
  `okf-describe` proposal's event creates or updates as its node's summary, set by the server alone
  and at no other time; null on every other content (a person's note, an agent instance's, an
  import's, another proposer's); nothing clears it — no later `update_content`, no reversal. It is
  not part of the content's image `{id, owner_node_id, revision, body}`, so no digest moves.
- **`kg_file_refs`** (schema 13) — `entry_id` (key), `node_id`, `node_kind`; the graph's state;
  see **Files**.
- **`kg_proposals`** (schema 8) — one immutable proposal revision, `id`
  `<proposal_id>/<revision>`: `status` (`open` | `approved` | `rejected` | `expired` |
  `superseded`), `reason`, `digest`, `change` (the `graph.apply` payload), `reviewers`,
  `expires_at_ms`, the proposer's actor, client, context, origin and source labels, and the
  decision's time, person and event. Private: synced to its proposer only; never replayed.
- **`kg_proposal_reviewers`** (schema 16) — the reviewer's inbox: one row per enumerated reviewer
  of one revision, `id` `<proposal_id>/<revision>/<reviewer_actor>`: `graph`, `reviewer_actor`,
  `proposal_id`, `revision`, `status` (always its revision's), `proposer_actor`, `expires_at_ms`,
  `created_at_ms`, `op_count` (the length of the revision's `change.ops`). Ids, status and counts
  only: never the change, never the source labels. Synced to its reviewer only; never replayed.
- **`kg_reviews`** (schema 8) — one review of an accepted event, equal to its `review`
  operation's after-image: `target_event_id`, `target_delta_digest`, `kind` (`acknowledgement` |
  `reversal`), `reviewer_actor`, `revision` `1`, `created_event_id`. Never updated or deleted.
- **`kg_receipts`** — the outcome of one request, `id` `<descriptor>/<request_id>/<client_scope>`:
  `descriptor`, `request_id`, `request_digest`, `outcome` (`accepted` | `proposed` | `conflict` |
  `rejected`; never `pending`), `reason` (a `rejected` receipt's stable code), `event_id` and
  `graph_seq` (an `accepted` receipt's, and only its), `detail` (bounded, safe JSON),
  `recorded_at_ms`.

An accepted change writes its entity rows, its event, every one of its operations, the head and
its receipt in one commit; a change refused for a business reason writes only its receipt. A
client replays a graph only from a complete prefix: events 1 to N with no gap, each with
exactly `op_count` operations whose digest is `delta_digest`.

**Outcomes.** A command's `applied` or `cached` answer is a transport acknowledgement whose
`commitSeq` bounds when the client's replica will see the receipt; it is never acceptance by
itself, and it lends its commit only to the request id it names. A client concludes from its
receipt (or the `graph.outcome` query), and only from the receipt whose id is its own
`<descriptor>/<request_id>/<client_scope>`: a request's receipt for another digest is
`idempotency_mismatch`. Without one, a `rejected` answer (the command ran and its commit was
refused) is terminal whatever its code; so is a refusal `idempotency_mismatch` or
`unsupported_version` (the stable code is the `operation.forbidden` message), and a server
fault (`kg.` code). Every other refusal, which may come before the command runs, and an answer
lost or unread, leaves the request pending under the same id until a receipt resolves it.

**Changes (`graph.apply`).** The payload is `{"ops": [<op>, …], "approval_id"?: <string>,
"event_time_ms"?: <integer> | null}`, 1 to 128 operations applied in order; every object is
closed (an unknown member is `invalid_change`). The operations, every member required unless
marked `?`:

| `op` | members |
| --- | --- |
| `create_node` | `id`, `kind`, `title` (non-empty), `description` (string or null), `properties` |
| `update_node` | `id`, `expected_revision`, `set`? (`{title?, description?, description_source?}`), `set_properties`?, `remove_properties`? (at least one; none empty) |
| `archive_node`, `unarchive_node` | `id`, `expected_revision` |
| `create_edge` | `id`, `from_id`, `to_id`, `type`, `properties`, `from_lifecycle_revision`, `to_lifecycle_revision` |
| `update_edge` | `id`, `expected_revision`, `set_properties`?, `remove_properties`? (at least one), `from_lifecycle_revision`, `to_lifecycle_revision` |
| `archive_edge`, `unarchive_edge` | `id`, `expected_revision`, `from_lifecycle_revision`, `to_lifecycle_revision` |
| `add_tag`, `remove_tag` | `node_id`, `tag`, `expected_revision` |
| `merge_nodes` | `target_id`, `target_revision`, `absorbed` `[{id, expected_revision}]` (at least one), `edges` `[{id, expected_revision, from_lifecycle_revision, to_lifecycle_revision}]` |
| `create_content` | `id`, `owner_node_id`, `body` |
| `update_content` | `id`, `owner_node_id`, `expected_revision`, `body` |
| `verify_assertion` | `id`, `expected_revision`, `sources` `[{edge_id, edge_revision, ref_id, ref_revision}]` (at most 64), `contents` `[{id, revision}]` (at most 64) |

The caller mints the ids of the nodes and edges it creates; a node's `kind` is fixed at creation.
A tag is named by its text, made canonical by keeper's tag policy (`tags` in the vectors); the
server reuses the graph's tag of that text or creates one (label null) and gives tags and
memberships their ids. Every precondition is the accepted state before the change:
`expected_revision` the entity's revision (a tag operation's, its node's), an edge's
`*_lifecycle_revision` its endpoint's `lifecycle_revision`; `null` (only where a node is named)
means the node is created by an earlier operation of the same change. `approval_id` is the
approval an agent acts under; the server derives every attribution. `event_time_ms` is the
source's time.

`description_source` names where a *generated* description comes from — a content of the same
node or a node carrying `$assertion` — and is set only together with a non-null `description`;
setting `description` without it makes the description authored and clears the provenance. A
`merge_nodes` or `verify_assertion` is the only operation of its change naming anything it names,
and a change holds at most one merge (`absorbed` and `edges` together at most 128).

A change with more than one create or explicit field/lifecycle operation for one entity, the same
canonical tag membership changed twice, a key both set and removed, a reference (an edge
endpoint or a tag operation, whatever precondition it names) to a node created only later, or
preconditions for one node that disagree (its revision across its operations, its lifecycle
revision across the edges naming it) is `invalid_change` from its payload alone. Against the graph
it is then, the first failure deciding:

1. each operation in order: a precondition the graph no longer holds — another revision, an
   entity it lacks, or a create of an id it has — is a `conflict`, whose `detail` is
   `{"entity": {"entity_type", "id"}, "precondition": "revision" | "lifecycle_revision",
   "current_revision": <decimal> | null}` (collapsed for a caller who may not read the graph);
   archiving what is archived, unarchiving what is active (or merged), removing a property or
   membership that is absent and adding a membership that exists are `invalid_change`; a node's
   or edge's final `properties` must still obey *Values*;
2. every typed reference written must name a node or content of the final graph at a revision
   it has had;
3. an edge this change creates, unarchives or updates and leaves active needs both endpoints
   active in the final graph, so an edge to an archived node is accepted only when the same
   change unarchives it; a `guidance_scope` edge must start at a `Guidance` node;
4. the active `contains` edges stay acyclic: for each `contains` edge `P → C` created or
   unarchived, a walk climbs from `P` a level at a time (a level: every active `contains` edge of
   the final graph into the frontier); past 64 levels, or past 10,000 edges read by all the
   change's walks together, it is `change_limit`, and a level with an edge from `C` (or `P` =
   `C`) is `invalid_change`. A level is read with a limit of one edge more than the budget still
   allows, never whole. Other relationship types may form cycles;
5. the final graph's own rules: every node written keeps its reserved members within its kind's
   rules; a description source resolves as above; a content's owner exists and a reference body
   names a `Resource`; and the verification rules below;
6. the event must fit its bounds (*Tables*), before-images included: `change_limit`.

**Merge.** `merge_nodes` absorbs nodes into an active, unmerged target: the target at
`target_revision`, each absorbed node active at its revision, and `edges` exactly the active
edges incident to any absorbed node, each under its `update_edge` preconditions taken from the
pre-merge endpoints — any difference is a `conflict`, so a dependency added or changed since the
read refuses with no effect. It expands, before the final checks, into one node `archive` per
absorbed node (`merged_into_id` the target, revision and lifecycle revision +1) and then one edge
`update` per listed edge (each absorbed endpoint rewritten to the target, same id, revision +1),
each with whole before- and after-images. Parallel edges keep their ids; archived incident edges,
tag memberships, contents and typed references stay with the absorbed node. `invalid_change`: a
`Guidance` or `Vocabulary` node, or one carrying `$assertion`, as target or absorbed; a rewritten
`guidance_scope` edge (a scope edge is retargeted only by archive and create); a rewrite that
would make a self-loop; a redirect cycle. A redirect chain longer than 8 hops is `change_limit`,
walked over `merged_into_id` with bounded reads. Rewritten `contains` edges are walked for
cycles like created ones. No operation clears `merged_into_id`: an unarchive of a merged node is
refused, and an `update_edge` never moves an endpoint.

**Verification.** `verify_assertion` (a person's alone; the server refuses it to an agent) is
accepted only against the exact state the person checked, read from the pre-change graph: the
node at `expected_revision`, active and carrying `$assertion`; `sources` exactly its active
outgoing `sources` edges (read through `kg_edges_from_active`), each at its revision, its one
top-level typed-reference property naming `ref_id` — the edge's `to_id` node, or a content that
node owns — at `ref_revision`, which is that entity's current revision; and `contents` exactly
the contents it owns (through `kg_contents_owner`), each at its revision. A difference is a
`conflict`. No active `sources` edge, a reference that is absent, null-revisioned or does not
resolve, an archived node or source target is `invalid_change`; more than 64 of either is
`change_limit`, read with a limit of 65. It writes one node `update` whose after-image differs
only in `status: verified`, `verified_at` (the server's acceptance time) and `verified_by` (the
authenticated person), never taken from the payload. A change may verify several assertions
(disjoint, since each locks what it names); each ends `verified`. A change that verifies may not
write any node or content one of its checked `sources` references — another assertion it
verifies included — because that verification would be stale on acceptance: `invalid_change`.
After it, every other write to a node
verified before the change — an update of any kind, a tag, an archive or unarchive — leaves it
`unverified` with null `verified_*` in that same operation, and a change to its `sources` edges
or contents is refused unless the same change holds an `update_node` of it; the content keeps its
own revision, and the node is never bumped on its behalf. Whether a verification is still
current is read, never written: it is, while the node is active and verified, it has 1 to 64
active `sources` edges, and every reference's revision is the referenced entity's current one
(`assertion_currency[]` in the vectors).

A refused or conflicting change writes only its receipt. An accepted one: a created node or edge
starts at revision 1 (a node at lifecycle revision 1, active), a new tag at revision 1; a node
touched in any way — fields, memberships, lifecycle — moves its revision exactly once, an archive
or unarchive also its lifecycle revision; an edge operation moves only the edge's revision. Its
event's operations follow the change's order: one node or edge operation of the same name per
node or edge operation; for a node only tag operations touch, one node `update` before its first
membership; for `add_tag` a tag `create` when the text is new, then the membership `create`;
for `remove_tag` the membership `remove`. Each image is the whole entity before the change and
after all of it: a node `{id, kind, title, description, description_source_id, properties,
lifecycle, merged_into_id, revision, lifecycle_revision}`, an edge `{id, from_id, to_id, type,
properties, lifecycle, revision}`, a tag `{id, text, label, revision}`, a membership `{id,
node_id, tag_id}`; an entity's row is its after-image. The accepted receipt's `detail` is
`{"affected": [{entity_type, id, revision, lifecycle_revision (nodes)}, …]}`, one per node,
edge and new tag in order of the change's first touch of each (which may differ from the
event's order). `algebra` in the vectors pins all of this.

**Content.** A content (`kg_contents`, schema 7) is created by `create_content` (revision 1;
its id new to the graph as a node, edge or content; its owner any node of the final graph) and
changed only by `update_content`, which names the content's id and owner node, both fixed for
good, and its expected revision; it replaces the body whole (`{"inline_text"}` of at most
32 KiB, or `{"reference": {resource_node_id, observed_revision}}` naming a `Resource`), moves
the content's own revision by exactly one, and moves nothing else — not the owner node's
revision. `contents` in the vectors pins the update rule; its operation is a `content`
`create` or `update` with the image `{id, owner_node_id, revision, body}`. A `create_content` or
`update_content` naming `generated_by` (or any member it does not define) is refused
`invalid_change`, directly and in a proposal.

An agent's event carries `context_id`, `origin_actor` (the person whose session the chain
starts from; null for a tool's run session, which has none), `origin_chain` `[{"session_id",
"agent_actor"}, …]` from that root session down to the acting one, and `approval_basis`
`{"basis": "approval", "approval_id", "grant_id", "origin"}`; a person's has `origin_chain` null
and `approval_basis` `{"basis": "direct"}`. A change accepted with no approval of the call,
because the actor's graph grant lets it land — a tool's anywhere inside its whole grant, always
with `mode` `apply` since a tool has no mode per root, an agent instance's under a root its grant
gives `apply` (story 114.6) — carries `{"basis": "grant", "grant_id", "grant_revision", "mode"}`:
snake_case, all four always present. `grant_id` is the grant's id in the map, `<domain>/<actor_id>`
(a domain name holds no `/`, so the id splits at its first);
`grant_revision` the map revision that wrote the grant, the `revision` the admin path lists for
it (an integer, 1 to 2^53−1); `mode` the mode that applied, one of `ask`, `propose`, `apply`.
Every form is closed and every member present, `null` where a value may be absent;
`approval_bases` in the vectors pins the four, and a client keeps the column as JSON, so a form
it does not know never stops it reading the event.

**Reads.** Registered queries whose params carry `version` (1) and `context_id` (null for a
person's device); a caller who may not read the graph is refused alike whatever exists:

| query | params | rows |
| --- | --- | --- |
| `graph.outcome` | `request_id` | `[]` or the caller's own `kg_receipts` row for it |
| `graph.get_node` | `id`, `include_archived` | `[]` or `[{<node image>, "tags": [<canonical text>…]}]` |
| `graph.get_edge` | `id`, `include_archived` | `[]` or `[<edge image>]` |
| `graph.get_content` | `id`, `include_archived` | `[]` or `[<content image>]` |
| `graph.history` | `after` (decimal, `"0"` first), `limit` (1–100), `filter` `{entity_id?, actor_id?, origin_class?}` | `[{"events": [{"event": <header>, "ops": [<op>…]}], "scanned_through": <decimal>}]` |
| `graph.proposals` | `after` (a revision id, absent or null first), `limit` (1–100) | `[{"proposals": [<summary>…], "next": <revision id> \| null}]` (schema 16; *Proposals and decisions*) |

Without `include_archived` a node is answered only while active, an edge only while it and both
its endpoints are, a content only while its owner node is. A history header is the event's row
without `graph` and the author columns,
JSON decoded. Every event in `(after, scanned_through]` that matches the filter is in `events`,
whole and ascending; `scanned_through` is the last position examined, matching or not, so an
empty or filtered page still moves the cursor and no later match is skipped. A page examines at
most 1,000 positions and holds at most `limit` events and 4 MiB of canonical event bytes beyond
its first event, and every event in it, the first included, is within the row bounds of
*Tables* (its header at most 128 KiB, its operations as for the event); a client refuses a page
outside these bounds, or an image outside its entity's shape. History is the retained events, never the pruned transport log.

**Read authority.** A graph read is exposed only under an authority the server answered for now,
through registered queries whose params carry `version` (1):

| query | params | rows |
| --- | --- | --- |
| `graph.admit_read` | `context`, `domain` | `[{context, session, permitted, sources, expires_at_ms, authority}]` |
| `graph.refresh_context` | `context` | the same row |
| `graph.read_status` | `domain` | `[{domain, authority}]`, for a person's device |

`authority` is `{"epoch": <decimal>, "digest": <lowercase SHA-256 hex>}`: the server's graph-read
authority epoch and its `(domain, principal)` digest. An agent's reader calls `graph.admit_read`
before it reads anything of a domain and `graph.refresh_context` again before it delivers a
result; a person's reader calls `graph.read_status`. A refusal (`operation.forbidden`, collapsed
for a caller who may not read), a domain missing from `sources`, or an authority other than the
one the result was computed under suppresses the result.

**Queries (`KG-Cypher/1`).** A native reader answers a bounded read-only Cypher subset from a
local projection of a complete accepted prefix, never from the server and never from the current
rows: one `MATCH` of one connected chain of at most 8 typed directed relationship segments; an
optional `WHERE` of at most 32 `AND`-ed comparisons of a property with a named parameter (`=`,
`<>`, `<`, `<=`, `>`, `>=`) or `IS [NOT] NULL`; `RETURN` of at most 16 aliased properties or one
`count(*)`/`count(variable)`; an optional `ORDER BY` of returned aliases; a literal `LIMIT`
1–1,000. Source at most 8 KiB; parameters a JSON object of at most 32 scalars and 64 KiB, numbers
normalised as values are. Labels, relationship types and property keys are reserved names or
their `K_`/`R_`/`P_` symbols; a node binding reads a node's structural fields, the six assertion
fields (projection version 2) or a tag's `id` and `text`, an edge binding an edge's. Anything
else is `query_unsupported`, any bound exceeded
`query_limit`. The renderer adds every binding's `id` ascending as the final sort keys, so ties
never depend on the engine. Only active nodes, tags, and active edges between active nodes are
visible; a membership is a `HAS_TAG` relationship to a `Tag` node. Archived entities are read
through the typed `get_node`/`get_edge`/`get_content` lookups, locally the same as the server's.
A content is never a query symbol. A result names
its domain, the prefix length N, the Syncular checkpoint, the schema, projection and engine
versions and whether the prefix is still the replica's whole history (`current`) or behind it
(`stale`). `queries[]` in the vectors pins the grammar and the renderer.

**The worker frames.** The query projection is built and read by a separate single-use worker
(`keeper-graph-query`). Its builder reads one manifest frame — domain, authority, N,
`prefix_digest`, Syncular checkpoint, `contract_schema` 8, projection version (3) and engine —
and
then exactly N event frames: `{graph_seq, event_id, op_count, delta_digest, ops}`, each op its
row without the before-image (the consumer has already verified every event's digest and
before-images against its own replay). `prefix_digest` chains from 64 zeros: each event's is the
SHA-256 hex of the previous digest, `graph_seq` and `delta_digest`, newline-separated. A frame is
at most 2 MiB, a prefix at most 100,000 events. Every Linux worker runs with exactly
`GQL_STMT_CACHE=0` and `GLIBC_TUNABLES` equal to `worker.linux_glibc_tunables` in the vectors.
`prefix_chains[]`, `manifests[]` and `worker` pin these. A `review` operation is checked and
skipped: no review is an entity of a generation (projection version 3).

**Proposals and decisions** (story 111.2, `keeper-graph-protocol::proposal`). `graph.propose`'s
payload is exactly `{proposal_id, base_revision, change, reviewers, expires_at_ms}`: a new
proposal (`base_revision` null, revision 1) or the next revision of an open one, a `graph.apply`
payload without `approval_id` validated as a write is, 1 to 16 ascending distinct reviewer actor
ids, and an optional expiry. Its receipt is `proposed` with `{proposal_id, proposal_revision,
proposal_digest}`; the digest is the SHA-256 of the JCS of `{version, graph, proposal_id,
revision, change, reviewers, expires_at_ms}`. `graph.decide` (`{proposal_id, proposal_revision,
proposal_digest, decision}`, `approve` | `reject`) is a person's who is enumerated on that
revision: an approval is the proposal's accepted event (the decider's request, actor, client and
origin class, context null, the proposer's origin, `approval_basis {basis: "proposal",
proposal_id, proposal_revision, proposal_digest, proposer_actor, proposer_client,
proposer_context}`) or terminally `rejected proposal_stale`; a rejection is `proposed` with the
revision's new `status`. A reviewer reads a proposal through `graph.proposal`, authorised per
call.

**The reviewer's inbox and list** (schema 16, RG C-03; `keeper-graph-protocol::inbox`). Every
revision `graph.propose` writes is written with one `kg_proposal_reviewers` row per member of its
`reviewers` (no more), and every transition of a revision — its supersession by the next
revision's `graph.propose`, an approval, a rejection, an expiry or staleness found by
`graph.decide` — moves exactly that revision's rows to its new `status`, in the same transaction as
the revision's own row; nothing else writes them, and a row's `status` always equals its
revision's. An expired revision's rows stay `open` until a decision finds it expired.
`graph.proposals` (`{"version": 1, "context_id", "after"?, "limit"}` and no other member) lists
exactly the revisions of this graph that are `open`, unexpired now (`now < expires_at_ms`, or no
expiry), enumerate the caller, and whose every source label the caller reads now — for a person's
device holding the reviewer role here now; anyone else (a person without the role or not
enumerated, an agent or a tool) lists none, never a refusal. Each summary is `{id, proposal_id,
revision, digest, reviewers, expires_at_ms, proposer_actor, created_at_ms, op_count}` (the change
is read through `graph.proposal`, the source labels never). Summaries ascend by revision id in byte
order, which is `(proposal_id, revision)` order since a proposal id is a fixed-length ULID; a page
holds the first `limit` after `after` (exclusive), and `next` is its last id when it holds `limit`,
else null. Refusals, in order: params not an object `operation.invalid_request`; a `version` other
than 1 `unsupported_version`; an unknown member, `context_id` absent, `after` not a revision id
(`<ULID>/<decimal ≥ 1>`) or `limit` not an integer 1–100 `operation.invalid_request`; then a
person's device with a non-null `context_id`, an agent without its admitted context, or a caller
who may not read this graph now `forbidden`, whatever exists. The server reads one reviewer's open
rows through `kg_proposal_reviewers_open` (`reviewer_actor`, `status`, `proposal_id`, `revision`),
drops a row whose own `expires_at_ms` is at or before now before it joins anything, joins each
remaining row to its `kg_proposals` row by `kg_proposals_revision` for the labels, compares ids in
byte order (Postgres `COLLATE "C"`, never a locale's collation), and keeps scanning past a hidden
row until the page is full or the rows end; a transition updates by
`kg_proposal_reviewers_revision`. `kg_reviewer` is granted to a person for their own actor id only
and to no agent or tool, as a read scope. A command's own push is checked apart from that grant: a
`graph.propose` push is allowed exactly the `kg_reviewer` values of the new revision's reviewers
and of the revision it supersedes, and a `graph.decide` push (an approval, a rejection, or an
expiry or staleness it finds) exactly those of the decided revision, beside the proposer's
`kg_proposal` value — whoever pushes, a person, an agent or a tool, never for any other value
(the pusher's own included unless enumerated), and never as a read scope
(`keeper-graph-protocol::inbox::push_allows`). The synced rows are a convenience, the read is the
authority: a row already synced is not withdrawn when its reviewer later loses the reviewer role or
a source label, so that reviewer keeps receiving the revision's status, proposer and `op_count`
(never its change or labels) as it moves; `graph.proposals` lists it no more. The
files inbox accepts the same; withdrawing such rows is a follow-up for both. The
`proposal_inbox` block of the vectors pins the rows (`inboxes[]`), the read (`lists[]`), a
client's decoding of its answer (`answers[]`) and a command's own push (`pushes[]`).

**Reviews and reversals** (`review`, `inverse`). `graph.acknowledge` (`{target_event_id,
target_delta_digest}`, a person with the reviewer role) adds one event of one `review` creation
(kind `acknowledgement`) and its `kg_reviews` row; the acknowledged event never changes and stays
reversible; a second acknowledgement is refused `invalid_change`. `graph.unreviewed` pages the
agent-origin `graph.apply`/`graph.reverse` events no review targets — a tool's among them,
whatever basis it landed under —, as `graph.history` pages.
`graph.preview_reversal` answers one event's server-derived inverse (its planned operations, a
restored membership's id null), the `expected` revisions and whether it applies now (`ready`,
`approval_required` — ready, but an agent's reversal needs its per-call `approval_id`; a person
never gets it —, `conflict` or `rejected`; any other outcome is unreadable and fails closed).
`graph.reverse` (`{target_event_id, target_delta_digest, expected,
approval_id?, event_time_ms?}`, never operations) re-derives the inverse, requires the current
graph to be exactly the target's after-images and `expected` exactly the plan's, and adds one
event: the inverse operations and one `review` creation of kind `reversal`, with
`reverses_event_id` set. An update restores the before-image (with one exception: a reversal that
restores the content `okf:summary` references writes the restored reference at that content's new
revision only when the event's before-image of that content has the revision the restored
reference records; otherwise the reference keeps its recorded revision, so a person's words
restored by reversing another event never read as generated), a create is archived, a merge is
restored (redirect cleared, endpoints put back) and its reversal re-merges; every revision moves
forward, no id is reused, and verification is never restored (always `unverified`). A reversal
is judged by forward's own per-operation refusals and whole-candidate validation (references,
endpoints, containment, node members, description provenance, content owners, verification),
differing only by the four inverse exceptions listed once at `candidate::Exception`:
restore-merged (an `unarchive` clearing `merged_into_id`), re-merge (an `archive` setting it,
judged by the merge rules: a survivor that is `Guidance`, `Vocabulary` or carries `$assertion`
is refused `invalid_change`), endpoint moves (only along a redirect the same reversal restores
or sets, never on a `guidance_scope` edge or into a self-loop), and the X29 normalisation. A
later dependent of a node the reversal archives (an active edge, an owned content, a
domain-visible reference written after the target) is a `conflict` whose precondition is
`dependency`; a `graph.reverse` conflict is reported as `reversal_conflict`. A content created on
a node the event did not create is not reversible, except when the same event's update of that
node set `okf:summary` to it under `okf:generator` `okf.describe`; that content is retained with
its `generated_by`, and the node's restored image names it nowhere. `inverses[]` (rows `describe-*`
pin both generated-text reversal rules),
`inverse_caps[]` (the 128-operation cap as generators: `creates` node creates, reversed, fit
with their review at 127 and refuse `change_limit` at 128), `reversals[]`, `reviews[]`,
`previews[]` (preview rows decoded or refused), `proposals[]` and `outcomes[]` pin these.

**Files** (story 116.5). A `Resource` node points at a file entry with `$locator` kind `internal`
and text `files:<domain>/<entry_id>` (116.1 decision 1). The locator names the entry by id and
carries no version (a version is `(entry_id, revision)`), so it follows renames, moves, deletes and
restores. A `Collection` node binds a `dir` entry through top-level property `okf:directory` set to
the same text. Each drive has one `Collection` under the domain's root `Collection`, bound to the
drive's own root `dir` entry (H-16); the domain's root `Collection` (carrying
`okf:profile_version`) is never bound. The legacy `internal` locator (`keeper:drive/notes`) is
resolved by nobody (`files.resolve` answers `unresolved`) and counts for no entry.

At most one active node of either kind may name an entry in a final candidate; a second is refused
`conflict` with detail `{"entity":{"entity_type":"node","id":<the other active
node>},"precondition":"file_ref","current_revision":<its accepted revision>}`. Whole-candidate
validation enforces this across `create_node`, `update_node` retarget, `unarchive_node`,
`merge_nodes` and every reversal (`graph.reverse`). `kg_file_refs` holds at most one row per entry
by one rule (H-10): the active node counting for the entry, else the one archived last; a node
merged away counts only when its survivor names the entry. The server writes `kg_file_refs` in the
graph command's own commit, never as an event operation, so `delta_digest` never covers it. Raw
sync writes to `kg_file_refs` are refused for person, agent and service clients alike, and no
`files.*` command (`files.change`, `files.import`, `files.reverse`) writes it. Deleting a file
leaves its row in place; restoring the file finds the same node. No graph change writes a manifest
row or moves an entry's revision. `keeper-graph-protocol::file_ref` implements the rule, and
`file_refs[]` and `file_ref_admissions[]` in `knowledge-graph.vectors.json` pin it. Whether an
entry exists in the domain and is a `dir` is the server's (`file_ref::admit`); another domain's id
answers as one that exists nowhere (`invalid_change`).

**Generated text** (story 117.3, profile version 2). A node's `description`, its summary (a content
the node owns that `okf:summary` references) and its `title` may be model-generated. Generated text
is proposed by a tool of kind `okf-describe`, never applied directly, and lands only in a
reviewer's approval of such a proposal (or a reversal).

| property | value |
| --- | --- |
| `okf:summary` | typed ref (`{"$ref": {"entity_type": "content", "id": <ULID>, "revision": <decimal>}}`) to the generated content at the revision the describe event gives it |
| `okf:model` | model id |
| `okf:prompt` | prompt version text |
| `okf:generator` | `okf.describe` |
| `okf:source_content_id` | what the text was made from: `{entry_id, revision}` of the document read, or `{entry_id, members}` of a folder described from its members (*What it was made from*) |
| `okf:plan` | `<job_id>/<ordinal>`, the job's effect identity (the meaning *Jobs* already gives it) |
| `okf:generated_title` | the proposed title's text |
| `keeper:source_kind` | `conversation` when the text was made from a recording's own transcript; no such property otherwise (profile version 3) |

*What it may be made from.* Nothing is generated from outside content (the drive's untrusted globs),
from a labelled file, or from or for anything whose path starts with `inbox/` or `00-inbox/`, the
person's own text there included (*Whose text in `inbox` an agent may read*). There is
one exception: a recording's `description` and `okf:summary` may be proposed from its own transcript,
although other people speak in it, under these conditions:

- The node is the recording's folder, one that directly holds `manifest.json`, or a `recording.json`
  whose `schema` is `keeper.recording.v1`, and the source is a file directly in it named
  `transcript.json`, `transcript.md`, `<name>.transcript.json` or `<name>.transcript.md`. A loose
  media file with a transcript beside it is no recording.
- The node's image after the change carries `keeper:source_kind` `conversation`, whether the untrusted
  globs hold the transcript or not. No text from another source may carry the property, one left from
  an earlier text included.
- The proposal's own operation sets the property, also when the node carries it already, so that a
  reviewer reads it in the proposal. The caller checks this: the images do not show it.
- The title stays as it was and no `okf:generated_title` stands: a title is never made from a
  transcript. While the title is a generated one, from another source, the proposal is refused: the
  title would lose its marker and read as a person's.
- No description or summary generated from another source stands beside the new text: the property
  speaks for both, so the proposal replaces or removes them.

The transcript itself stays outside content wherever it lies, the untrusted globs or not: nothing is
made for its own node, and a file with one of the four names above is no source for any node but its
own recording. The exception grants no
right to replace a text a person wrote. `keeper-graph-protocol::generated::admit_describe` judges a
proposal by the node's images before and after it and by facts the caller establishes (the two paths,
whether the folder is a recording, whether the source is outside content or labelled); a refusal is
the bare code `invalid_change`, and `describes[]` in `okf-profile.vectors.json` pins it. Only a
describe approval or a reversal writes `keeper:source_kind`, as the other names of the table, and it
is never removed while a text it covers stands: a proposal from another source is refused unless it
replaces or removes the description and the summary that came from the conversation. The images do not
show that a person rewrote a summary, since its reference stays as it was: such a summary counts as
standing, and the proposal is refused.

*What it was made from.* `okf:source_content_id` has one of two shapes, told apart by `revision` and
`members`: a source that has neither or both is not known. A document's names the entry and the `revision`
that was read, decimal text or a number. A folder's own entry does not move when its members do, so a
folder's names the entry and, in place of a revision, what its members said: `members` is the sha-256, in
hex, of one line `<node id> <sha-256 of its description in hex>\n` for each described member, by node id.
The members are the active nodes the folder's active `contains` edges lead to, each once; one without a
description (null) has no line, and a folder with no described member has the digest of no line at all. The hex
is lowercase, and a description counts by the UTF-8 bytes it is stored in, not by what a walk's row shows of
it. Every such description counts, also one no text may be made from, so a reader needs the graph's rows and
nothing else. `keeper-graph-protocol::generated::members_digest` makes it; `memberDigests[]` and `sources[]` in
`okf-profile.vectors.json` pin both shapes.

A describe approval gives a node a description and a summary's content together, since a description is
marked by that content alone. Where there is no overview to write, as for a folder that is told by its
members, the node still owns the content `okf:summary` names, and its text is empty: a reader shows no
overview then, and never an empty one.

*How a reader tells:*

- A node has a summary reference while `okf:generator` is `okf.describe` and `okf:summary`
  references a content it owns.
- A summary is generated while the node has a summary reference and that content's current revision
  is the one `okf:summary` records (any later write of the content moves its revision, and the text
  is then its writer's).
- A description is generated while the node has a summary reference and `description_source_id` is
  that same content (`description_source_id` alone never decides).
- A title is generated while `okf:generator` is `okf.describe` and `title` equals
  `okf:generated_title`.
- Any of them is stale when what it was made from is not now what `okf:source_content_id` records: the
  document's entry has another revision, or the folder's members have another digest.
- Whether it is stale is not known while the source has neither shape, while the reader does not know the
  entry's revision, and while it does not hold every member with its whole description. A reader that says how
  a text stands says so then, and never that the text is current.
- The generated texts come from a conversation while any of the three is generated and
  `keeper:source_kind` is `conversation`; once a person has rewritten them all, the mark says nothing.
  `graph.inspect` says so with the node and with its summary's content.
- A content is a person's note only while its `generated_by` is null.

A content's `generated_by` marker says where a content came from, not whose its present text is; a
content holding it is never listed, shown or exported as a person's note. A consumer that builds
state from the events derives it: a content is marked from the first event in which its owner's
after-image holds `okf:generator` `okf.describe` and an `okf:summary` naming it
(`keeper-graph-protocol::generated`, vectors `generated_marks[]`). A walking read's row carries
`generated: {fields, stale, conversation?}` when any of the three is generated (`fields` strictly
ascending of `description`, `summary`, `title`; `stale` is `true` when a text is known to be stale and
`false` otherwise, so `false` does not say that it is current; `conversation` is `true` when the texts
come from a conversation, and absent otherwise); a node with none has no `generated` member; `walks.rows[]` and
`walks.invalid_rows[]` pin it. A hand-written note is a content (`kg_contents`) whose
`generated_by` is null and which no reserved property and no `description_source_id` names, kept
out of `description`.

**Modules and priorities** (profile version 3; `keeper:written` version 4; metadata properties version 6). The reserved namespace
`keeper:` holds sixteen names (ten below, plus six in *File and node metadata*). A module's node is a `Collection` with `keeper:module`, not a kind of its own.

| name | of | on | value |
| --- | --- | --- | --- |
| `keeper:module` | property | `Collection` | the module that draws it: one word `[a-z][a-z0-9]*`, at most 64 bytes; an open set, so an id a reader does not know is no error |
| `keeper:priority` | property | any kind | an integer 0–99, lower first, shown with two digits |
| `keeper:status` | property | any kind | `open`, `doing`, `done` or `dropped` |
| `keeper:tag` | property | `Collection` | the defined tag whose members it shows, in its canonical text, of one or two levels (`product/benchmarks`) |
| `keeper:versions` | property | `Resource` | the names a person gave to revisions of its file: a list of at most 50 `{"revision", "name"}`, each revision and each name once |
| `keeper:source_kind` | property | `Resource` or `Collection` | `conversation`; reserved for generated text (*Generated text*) |
| `keeper:written` | property | `Resource` | `true` or `false`: whether the file's text was written in keeper's own editor at the person's hand |
| `keeper:target` | relation | `Resource` or `Collection` → `Collection` | where an inbox item is meant to go |
| `keeper:configures` | relation | `Resource` or `Collection` → `Collection` | the module's node a settings node belongs to |
| `keeper:variant_of` | relation | `Resource` → `Resource` | the main file a parallel version is kept beside |

`keeper:priority` runs the other way than `okf:importance`: 0 comes first, where importance 100 ranks
highest. A value or a kind outside the table is `invalid_change`, the bare code: it names no value and
no id. The rules bind the sixteen `keeper:` names (ten above and six in *File and node metadata*) and the text of `okf:resource` (*What a page says*); every other
`okf:` name, custom names and a `keeper:` name the profile does not define pass them, and whether a name
is declared is judged elsewhere. They see one node, or one edge and the kinds of its two endpoints.
In `keeper:versions` a `revision` is the entry's, as the drive writes it, a decimal text. A `name` has 1 to 60
characters, counted as Unicode code points, with no white space at its ends and no control character, and two
names that differ in case alone are one, each character put in lower case by itself as a tag's is. A named version
is never removed (*Which old versions may go*), so whoever writes the list keeps the entries it does not change.

`keeper-graph-protocol::okf` implements them (`Profile::check_node`, `Profile::check_edge`) for whoever
judges a change, and `nodes[]` and `edges[]` in `okf-profile.vectors.json` pin them. A domain whose root
holds `okf:profile_version` 2 lacks the names and reads as before, one that holds 3 lacks `keeper:written`,
one that holds 4 lacks the three names of version 5 (*What a page says*), and one that holds 5 lacks the six
metadata names of version 6 (*File and node metadata*); an upgrade adds what is missing and
changes no earlier definition but for its `schema.version`.

*Who may take a version's name away.* A person alone. An event takes a name away when an entry of `keeper:versions`,
its revision and its name, is in the node's image before it and not after it: the name is gone, was given to another
revision, or another name stands in its place; and also when the node with its names points at another file, or when a
list that nobody can read is changed, since that keeps every version of the file while it stands. Such an event is
accepted only with `origin_class` `human` and the basis `direct` or `proposal`: a person's own direct change, or
their approval of what an agent, a tool or a job proposed. In a personal domain it is its own person's alone. Any
other sender is refused `forbidden`, an agent whose call a person approved among them: it proposes. A reversal is judged
as any other event, and a tool that writes a node whole keeps the names in it. Giving a name is anyone's who may
change the node, and an archived node's names hold. `keeper-graph-protocol::okf::admits_names` is
the rule and `versionNames.changes[]` pins it. What the server cannot see, a device keeps to: a program that asks
keeper for a change never takes a name away, unless the person decides that change in keeper's own window
(`okf::takes_name`).

*Who may set the mark `keeper:written`.* Only keeper's own editor sets it, at the person's hand, so an
event may set it only as a person's own direct change: `origin_class` `human`, basis `direct`, and in a
personal domain the `actor_id` of its own person. An agent, a tool, an approved proposal and another
member of a personal domain are refused `forbidden`. A change sets the mark when a node's image after it
carries the property and the image before did not, or carried another value; and also when a mark that
stands `true` comes to count for a file it did not count for, because the node's `$locator` names another
file or the archived node is active again. Otherwise an agent could lay the mark on what somebody
uploaded without ever writing it.

`true` comes only with the node it is made with. Adding it to a node that stands, turning a `false` one and
pointing a marked node at another file are refused `forbidden` to everyone, the person included, and so is
the reversal that would put a mark back: nobody can tell what bytes came meanwhile. A reversal is whole or
not at all, so an event that took a mark away among other things is undone by a new change. An archived
marked node may come back for the file it had, by the person's own change; anybody else takes the mark away
first. Leaving the mark as it is and taking it away are anyone's who may change the node.
`keeper-graph-protocol::okf::admits_mark` is the rule and `marks.changes[]` pins it. What the server cannot see, a device keeps to:

- It gives the mark to a note newly begun in its editor, with the node it makes for it, and to nothing else:
  not to a conflict copy, a file made anew after it was deleted, a duplicate, a restored version, or a note
  begun from other text. In another person's personal domain it leaves the mark out.
- Before it puts bytes its editor did not write into a file, it takes the mark away from every node that names
  the file, an archived one and one still waiting to be sent too, and it waits until that is accepted: an
  upload put over a note, another file's version. And it sends a marked node only while the file still holds
  the bytes its editor wrote.
  What a program wrote into the person's synced folder is no such case (*Whose text in `inbox` an agent may
  read*, known limits).
- A program that asks keeper for a change never sets the mark: keeper refuses one that would set it
  (`okf::sets_mark`), whether or not it names the mark.
- What a file's text says never sets it: a frontmatter key of that name is an unknown key, held under
  `okf:extra`.

A build sets no mark before it keeps to all four. The server enforces its part before profile version 4, or
a later one, which holds the mark too, is applied to any domain, and a domain gets such a version only when
every keeper its person uses keeps to them: an older one would put an upload over a marked note and leave the
mark.

**What a page says** (profile version 5, D-67). A drive's Markdown page says its title, tags, sources and the
rest in its frontmatter, by the [Open Knowledge Format](https://github.com/open-knowledge-format/open-knowledge-format/blob/main/SPEC.md)
0.3, sections 4 to 7. Whoever writes a page's node reads the page the same way, and `okf-format.vectors.json`
pins it. A page is read as its drive's version says: `okf_version` in `.okf/config.yaml`, else in the
frontmatter of the `index.md` at the drive's root, and `okf:drive_okf_version` on the drive's `Collection`
tells a device. Where a drive declares none, or one before 0.3, the page is read as before:

| | 0.3 | before it, or none declared |
| --- | --- | --- |
| a path field without a leading `/` (`sources[].resource`, `superseded_by`) | starts at its own file | the same, and at the drive's root when that names no file |
| `tags` written as one text | one tag | parted at commas |
| the words of YAML | those of 1.2: `no` is a word | those of 1.1 |
| a percent-encoded path field | decoded whole | `%20` alone |
| `timestamp` without `generated` | an unknown key | the text's last change |

In every version a path with a leading `/` starts at the drive's root and any other at its own file; a link in
the page's body is tried nowhere else, and what lies outside the drive is never read. A null, an empty text
and an empty list are an absent key, and one item is a list of one. A `status` outside the three words is kept
and is not `stable`. A check holds only when it was made at or after `generated.at`, or the page has no
`generated`; a `generated` that does not say when, in whatever shape, leaves no check standing. A `stale_after`
that is no date of RFC 3339 is malformed, never fresh.

Version 5 adds the three names a page of 0.3 needs, and changes nothing of version 4's:

| name | of | on | value |
| --- | --- | --- | --- |
| `okf:superseded_by` | relation | `Resource` → `Resource` | the page that replaces this one; it counts only beside `okf:status` `deprecated` |
| `okf:stale_after` | property | node | the text of `stale_after` as written, a malformed one too |
| `okf:resource` | property | node | the address of what the page describes, or of the source a connection's folder follows: a text of at most 4,096 bytes that the grammar of `$locator` admits, so one with a credential in it is `invalid_change` |

Who writes a page's node uses a name only where the domain's applied profile has it (`okf:profile_nodes` on its
root), since the server refuses the change otherwise. Where the profile lacks it, and where `resource` is not
such a text or `superseded_by` is no path in the drive, the key is one the profile does not name and belongs in
`okf:extra`; a device leaves `stale_after` out there, as it always did. A path that names no page of the graph,
a folder's among them, gives no edge.

**File and node metadata** (profile version 6). Version 6 adds six optional `keeper:` properties for file and
node metadata, leaving every version 5 definition unchanged but for its `schema.version`:

| name | of | on | value |
| --- | --- | --- | --- |
| `keeper:mime` | property | `Resource` | canonical lowercase RFC 6838 `type/subtype` without parameters, each part `[a-z0-9][a-z0-9!#$&^_.+-]*`, at most 128 bytes |
| `keeper:created_at` | property | any kind | strict RFC 3339 date-time string (`YYYY-MM-DDTHH:MM:SS(.frac)?(Z|[+-]HH:MM)`), uppercase `T` and `Z`, valid calendar date, up to 9 fractional digits, at most 64 bytes |
| `keeper:modified_at` | property | any kind | strict RFC 3339 date-time string with the same grammar and bound as `keeper:created_at` |
| `keeper:size` | property | `Resource` | non-negative safe integer in `0..=9_007_199_254_740_991` (bytes) |
| `keeper:author` | property | any kind | non-empty trimmed UTF-8 string of at most 512 bytes with no control, BOM (`U+FEFF`), or line/paragraph separator (`U+2028`/`U+2029`) characters |
| `keeper:meta` | property | `Resource` or `Collection` | KG1-valid JSON object (never a top-level `$ref` wrapper) holding structured extracted or inferred metadata beyond the named properties, at most 16,384 canonical JSON bytes |

A value or a kind outside the table is `invalid_change`, the bare code. Readers that surface a note's creation
date prefer a valid `keeper:created_at` when present and fall back to `okf:extra.created` and file history otherwise.

**Vectors, reserved.** Table name `kg_vectors`, key `(subject_type, subject_id, model, chunk)` and
per-graph scope variable `kg_vectors` are reserved. Its rows will be derived and disposable, never
an event and subject to no graph limit, written by a job kind's tool identity using a per-domain
provider; a label-less reader sees no labelled entry, and nothing under untrusted globs is indexed
until D-34's mark (G-20). Neither the table nor any granted `kg_vectors` variable exists yet; a
test over `syncular.json` holds that.

### Domain capacity

One generation of a domain's graph holds at most the three graph limits of `limits.json`, which
equal the worker's `MAX_EVENTS`, `MAX_ENTITIES` and `MAX_EXPORT_BYTES`: `graphMaxEvents`
(100,000 events), `graphMaxEntities` (1,000,000 entities) and `graphExportMaxBytes`
(1,073,741,824 bytes). The server keeps a threshold below each limit and refuses an event that
would carry a domain past one with a terminal `rejected` receipt, code `change_limit`, and
`detail` `{"limit":"domain","measure":"events"|"entities"|"export_bytes"}`, before any approval
is consumed. The domain stays readable; nothing it holds shrinks, so acknowledgements and
reversals are refused too.

The server counts each measure over the accepted prefix. Events are the head's `graph_seq`.
Entities are every `create` operation, reviews included: at least the worker's count (every
non-review entity ever created, a removed membership kept) and the consumer's (live images,
reviews included). Export bytes are the sum of every event's frame line, its JCS text and
newline, the manifest line excluded; a line is
`157 + digits(graph_seq) + digits(op_count) + (op_count − 1) + Σ op + 1`, an operation
`118 + digits(ordinal) + len(entity_type) + len(operation) + R + V`, where `R` is 4 for a null
`after_revision` or its length plus 2, and `V` is 4 for a null `after_value` or the length of its
canonical text. `graph-capacity.vectors.json` pins the frame lines and each history's counts.

## The drive

Each database holds one domain's drives as synced manifest rows (schema 10, `0010_files`). Rows are
written only through registered `files.*` commands, never by a raw sync write, and no row is ever
physically deleted; the bytes of an old version may be (*Which old versions may go*). The contract names no server, database or bucket; a server serving schema 9
keeps serving older clients through the schema window (116.2 proves it). `files.vectors.json` and
`files.media-types.json` pin every shared rule, and `keeper-files-api` is keeper's implementation.

**Tables.** Every files table uses `id` as its single primary-key column. Entry, event, request and
change-set ids are ULIDs (`^[0-7][0-9A-HJKMNP-TV-Z]{25}$`); entry `revision` and event `seq` are
server-assigned decimal strings starting at `"1"` on create and incremented by 1 on each accepted
change that touches the row. No table has a `path` column: an entry sits in its parent `dir` by
`parent_id`, `name` and stored `name_fold`, and a drive's root is a `dir` row whose `parent_id` is
its own `id`.

- `files_entries` (`files_drive` on `drive_key` = `<domain>/<drive>`): `id`, `domain`, `drive_key`,
  `parent_id`, `name`, `name_fold`, `kind` (`file` | `dir`), `content_id` (plain text
  `sha256:<64 lowercase hex>`, null for `dir`), `size` (null for `dir`), `media_type` (null for
  `dir`), `mtime_ms` (null for `dir`), `mode` (`normal` | `executable`), `revision`, `lifecycle`
  (`live` | `deleted`), `created_event_id`, `updated_event_id`, `updated_seq`, `author_actor`,
  `author_client`.
- `files_entry_sources` (`files_sources` on `domain`; written only by the server, from 120.2): `id`,
  `domain`, `revision`, `sources` (JSON), `author_actor`, `author_client`.
- `files_events` (`files_page` on `page_key` = `<domain>/<yyyy-mm>`, `<domain>/logs/<yyyy-mm>` or `<domain>/import`): `id`,
  `domain`, `seq`, `page_key`, `descriptor`, `request_id`, `request_digest`, `actor_id`,
  `client_id`, `origin_class`, `origin_actor`, `origin_chain`, `context_id`, `approval_id`,
  `approval_basis`, `proposal_id`, `change_set_id`, `job_id`, `job_ordinal`, `job_attempt_id`,
  `reverses_event_id`, `event_time_ms`, `recorded_at_ms`, `op_count`, `delta_digest`,
  `author_actor`, `author_client`.
- `files_event_ops` (`files_page` on `page_key`): `id` (`<event_id>/<ordinal>`), `domain`,
  `event_id` (references `files_events(id)`), `ordinal`, `page_key`, `entity_type` (`entry` |
  `review`), `entity_id`, `operation` (`create` | `replace` | `move` | `delete` | `restore` for
  entries; `create` for reviews), `before_revision`, `after_revision`, `before_value`,
  `after_value`, `before_content_id`, `after_content_id`, `author_actor`, `author_client`.
- `files_head` (`files_domain` on `domain`): one row per domain, `id` = `domain`, `seq`, `event_id`
  (no declared reference, since events sit under `files_page`), `digest` (newest event's
  `delta_digest`), `drives` (`[{"name","root_id"}]` sorted by `name`), `author_actor`,
  `author_client`.
- `files_receipts` (`files_client` on `client_scope`): `id`
  (`<descriptor>/<request_id>/<client_scope>`), `client_scope`, `descriptor`, `request_id`,
  `request_digest`, `outcome`, `reason`, `event_id`, `seq`, `detail`, `recorded_at_ms`,
  `author_actor`, `author_client`.
- `files_proposals` (`files_proposal` on `proposer_actor`; schema 14, `0014_files_review`): `id`
  (`<proposal_id>/<revision>`), `domain`, `proposal_id`, `revision`, `status` (`open` | `approved`
  | `rejected` | `expired` | `superseded`), `reason`, `digest`, `change` (JSON), `reviewers`
  (JSON), `expires_at_ms`, `proposer_actor`, `proposer_client`, `proposer_context`, `origin_actor`,
  `origin_chain` (JSON), `source_labels` (JSON), `created_at_ms`, `decided_at_ms`, `decided_by`,
  `decided_event_id`, `change_set_id`, `job_id`, `job_ordinal`, `job_attempt_id`, `author_actor`,
  `author_client`.
- `files_proposal_reviewers` (`files_reviewer` on `reviewer_actor`; schema 14, `0014_files_review`;
  ids and status only, never content): `id` (`<proposal_id>/<revision>/<reviewer>`), `domain`,
  `reviewer_actor`, `proposal_id`, `revision`, `status`, `proposer_actor`, `change_set_id`,
  `expires_at_ms`, `op_count`, `author_actor`, `author_client`.
- `files_reviews` (`files_page` on `page_key`; schema 14, `0014_files_review`): `id`, `domain`,
  `page_key`, `target_event_id`, `target_delta_digest`, `kind` (`acknowledgement` | `reversal`),
  `reviewer_actor`, `revision`, `created_event_id`, `author_actor`, `author_client`.

**Scopes and grants.** A person is granted `files_drive`, `files_domain` and `files_page` only when
holding `reader` or above in the domain — never `'*'`, never from domain membership alone. A
credential with no role or file class in the domain is granted none of these rows. `files_sources`
is never allowed to a person, whatever the role; only agent instances and tools holding a file class
in the domain may be granted it. `drive_key` is the finest scope key, so a device holds a whole
drive or none; deeper folder roots are enforced on commands, never by scopes. `files_client` is each
caller's own `(actor, client)`. A person is allowed `files_proposal` and `files_reviewer` for their
own actor id only; agents and tools hold `files_proposal` for their own actor id and hold no
`files_reviewer` value.

**The reserved drive's pages (story 121.2, ruling C-121.2-1).** An event with an operation on an
entry that is in `.keeper-logs` before or after it — a create, replace, delete or restore there, a
move into or out of it, and a carried descendant of such a move — lands on `<domain>/logs/<yyyy-mm>`
of its `recorded_at_ms`, whatever its descriptor (the admin path's create of the drive, an
import's, a reversal's). A change (any descriptor, a proposal's and a reversal's included) that
has such an operation and also one on an entry outside the drive both before and after it is
refused `invalid_change`, so no event hides another drive's history. A `files.acknowledge` event
lands there when one of its targets does, whatever the targets' order; one whose targets mix a
`logs` page and another page is accepted (a change set's acknowledgement collects both) and its
other targets' reviews are then on the `logs` page too. Every other event keeps `<domain>/<yyyy-mm>` or
`<domain>/import`. The page is fixed when the event is written and never moves, so the rule is
"where the entry was when the event was written": an entry's later events outside the drive stay
on the month pages, and its earlier events there stay where they were. The `logs` months are
granted only to the domain's own person (`domain_person`) and to the import identity, which holds
every drive; never to another member, whatever the role, to an agent, tool or job, or to the
admin path (whose create command is allowed the page it writes only while it runs, as a running
command's `files_drive`). Only the second `/` segment `logs` marks such a page (a domain name holds
no `/`, a month is digits). To a caller not granted them, an event on a `logs` page is absent
everywhere: `files.history` neither lists it nor counts it toward `limit`, `files.unreviewed` does
not list it, `files.preview_reversal` and `files.reverse` answer `conflict` (`absent`) as for an
unknown id, and `files.acknowledge` refuses it `invalid_change` as an unknown target. So is what
only such an event names: a revision or content id that no other operation on the entry names is
absent to that caller, so `files.resolve` with that `revision` answers `missing`, and a byte grant
for that content id answers as for an absent id. A revision or content id the entry holds now, or
that an operation on a page the caller reads names (before or after it), stays readable
(`rules::revision_content`, `rules::holds_version`). What this leaves visible, on purpose:
`files_head` (`seq`, `event_id`, `digest` and `drives`, which names `.keeper-logs` and its root
id) and the gaps the hidden events leave in `seq`; an entry moved into the drive leaves the
member's drive with no event they can read, and one moved out appears with none, with the revision
and content it left with. Vectors: `page_keys`, `logs_pages`, `cases: logs-page-*`,
`history: history-logs-pages`, `versions`, `reviews: review-acknowledge-logs-page-hidden-as-absent`,
`reviews: review-acknowledge-mixed-pages-*`.

**Requests.** Every `files.*` command's `params` is the closed envelope
`{"version": 1, "request_id": <ULID>, "context_id": <ULID> | null, "approval_id"?: <ULID> | null, "job"?: {"job_id", "ordinal", "attempt_id"} | null, "payload": {…}}`.
`request_digest` is the lowercase hex SHA-256 of RFC 8785 canonical JSON of
`{"version", "descriptor", "context_id", "approval_id", "job", "payload"}`. `delta_digest` is the
lowercase hex SHA-256 of canonical JSON of the event's ordered operations array. Every `files.*`
command runs with lock mode `shared`.

- `files.change`: `{"operations": [op…], "change_set_id"?: <ULID> | null, "event_time_ms"?: <int> | null}`
  (at least one operation; mixed kinds `create`, `replace`, `move`, `delete`, `restore`; one entity
  at most once per change).
- `files.put` (file `create` or `replace`), `files.move`, `files.delete`, `files.restore`:
  `{"operation": op, "change_set_id"?: <ULID> | null}` — one-operation shorthands of `files.change`.
- `files.import`: `{"operations": [op…], "change_set_id": <ULID>, "event_time_ms": <int>}` (both
  required), each operation carrying `provenance: {"drive", "commit", "path"}` and `git_mode`
  instead of `mode` on file creates/replaces, with no `mtime_ms`.
- `files.reverse`: `{"event_id": <ULID>}` (implemented in 116.3). `files.preview_reversal` and
  `files.history` are read-only queries (like `files.freshness`), not commands.
- `files.propose`: `{"proposal_id": <ULID>, "base_revision": <decimal> | null, "change": {"operations": [op…], "event_time_ms"?: <int> | null}, "reviewers": [<actor_id>…] | {"role": "reviewer"}, "expires_at_ms": <int> | null, "change_set_id"?: <ULID> | null}`.
- `files.decide`: `{"decisions": [{"proposal_id": <ULID>, "proposal_revision": <decimal>, "proposal_digest": <hex>, "decision": "approve" | "reject"}…]}`.
- `files.acknowledge`: `{"targets": [{"target_event_id": <ULID>, "target_delta_digest": <hex>}…]}`.
  `files.proposal`, `files.proposals` and `files.unreviewed` are read-only queries, not commands.
- `files.start_removal`: `{"keep_days", "scope", "folders"?}`, the owner's start of the removal of old
  versions; `files.old_versions` is the query beside it (*Which old versions may go*).

**Outcomes.** `files_receipts.outcome` is `accepted`, `proposed` (from 116.6, `detail` carrying
proposal id, revision and digest), `conflict` or `rejected`. Receipts work as KG1's: a `request_id`
once bound to a `request_digest` returns its earlier outcome on replay and refuses a different
digest with `idempotency_mismatch`. Every accepted command writes its entry mutations, one
`files_events` row, its `files_event_ops` rows, the updated `files_head` and its `files_receipts`
row in one commit; a refused command mutates no manifest row and writes only a receipt.

**Evaluation order.** The first failing step decides:

1. `version` ≠ 1 → `unsupported_version`.
2. `request_id` bound to another digest → `idempotency_mismatch`; same digest → earlier outcome.
3. Reserved envelope fields: non-null `approval_id` from anyone but an agent instance →
   `reserved_field`, and from an agent one that is not a qualified approval id (*An agent's
   write*) → `invalid_change`; non-null `job` from anyone other than a job caller →
   `reserved_field`, null `job` from a job caller → `forbidden`; non-null `context_id` from
   person, tool, job, import or admin → `reserved_field`, null `context_id` from agent →
   `forbidden`.
4. Command dispatch: `files.import` from anyone but the import identity, or import sending anything
   else → `forbidden`; the admin path (`kind: "admin"`, the operator, story 121.2) sending anything
   but `files.change` → `forbidden`; unknown descriptor → `invalid_change`.
5. Grant read (rooted callers): unknown mode → `unknown_mode`; unknown class → `invalid_change`.
6. Payload parse and shape → `invalid_change`; any `sources` member → `reserved_field`; invalid
   entry or drive name → `invalid_name`.
7. Authority: person `reader` (write or reverse), person `editor` or rooted caller reversing another
   actor's event, or drive create by non-owner or rooted caller → `forbidden` (import may create a
   drive only as operation 0 of `files.import`); drive name folding to `.keeper-logs` →
   `reserved_name` for every sender but the admin path; the admin path sending anything but drive
   creates, or a reversal → `forbidden`; a person other than the domain's own (`domain_person`)
   touching any location in `.keeper-logs`, whatever the role → `forbidden`; rooted caller touching any location outside its covering `write`
   (and, for a reversal, `reverse_own`) roots → `outside_roots`; strictest mode `propose` →
   `propose_required`; an agent's strictest mode `ask` with null `approval_id` →
   `approval_required` (story 120.2).
8. Per-operation preconditions in order: create of an existing id → `conflict` (`absent`); missing
   entry or wrong revision → `conflict` (`revision`); wrong lifecycle → `conflict` (`lifecycle`);
   replace of a `dir` or move of a drive root → `invalid_change`; absent, deleted or non-`dir`
   parent → `parent_invalid`.
9. Final state: moving a `dir` into itself or a descendant → `move_into_self`; live touched entry
   without a live `dir` parent → `parent_invalid`; duplicate `name_fold` among live siblings or live
   drives → `conflict` (`name`); deleted `dir` (root included) with a live child → `not_empty`;
   named `content_id` absent from the domain's key space (or unreadable to a rooted caller) →
   `content_absent`; charged operations > 128 → `change_limit`; an operation on an entry in
   `.keeper-logs` before or after it alongside one on an entry outside it before and after →
   `invalid_change` (*The reserved drive's pages*).
10. Accept: assign `seq = head + 1`, write event, ops, row revisions, updated head and receipt.

**Refusal codes (closed).**

- `unsupported_version`: envelope `version` is not `1`.
- `idempotency_mismatch`: `request_id` was already bound to a different `request_digest`.
- `invalid_change`: malformed payload/operation, unknown descriptor/class, duplicate entity, a
  change mixing the reserved drive with another drive, or illegal op (such as replacing a `dir`,
  moving a drive root, `executable` dir, or bad `git_mode`).
- `invalid_name`: name is not a single `keeper-paths` segment, contains NUL, or exceeds 255 UTF-8
  bytes.
- `reserved_name`: drive name folds to `.keeper-logs`, sent by anyone but the admin path.
- `reserved_field`: a reserved field (`approval_id` from anyone but an agent instance, `job` from a
  non-job caller, `context_id` from non-agent, any `sources` member, or non-null
  `approval_id`/`origin_chain`/`context_id` on a `release` event).
- `forbidden`: caller lacks role/identity authority (reader write, a reader reversing, an editor or
  agent/tool/job reversing another's event, non-owner drive create, a person other than the domain's
  own touching `.keeper-logs`, non-import `files.import`,
  agent with null `context_id`, job caller with null `job`, non-proposer revising a proposal, or
  non-reviewer deciding/acknowledging/reading reviewer queries).
- `outside_roots`: rooted caller touches an entry or parent outside its covering `write` (and, for a
  reversal, `reverse_own`) roots.
- `propose_required`: strictest covering mode for a rooted caller's write or reversal is `propose`.
- `approval_required`: an agent's write or reversal whose strictest covering mode is `ask` names no
  `approval_id` (story 120.2); the server answers the same code for an agent's `apply` write in an
  untrusted session.
- `unknown_mode`: caller's grant carries a mode outside `ask`, `propose`, `apply`.
- `conflict`: precondition failure (`absent`, `revision`, `lifecycle`, `dependency` or sibling/drive
  `name`; `setting` for `files.start_removal`).
- `parent_invalid`: named parent does not exist, is `deleted`, or is not a `dir`.
- `move_into_self`: a `dir` is moved into itself or one of its descendants.
- `not_empty`: a `delete` targets a `dir` (including a drive root) that still has a live child.
- `content_absent`: a create or replace names a `content_id` not present in the domain's file key
  space (or not readable/uploaded by a rooted caller). Where the content was a version that was removed,
  `detail` is `{"reason": "version_removed", "removed_at_ms"}`, for a change and for a reversal, to a caller who
  could have read it (*Which old versions may go*).
- `change_limit`: charged operations exceed 128.
- `proposal_stale`: a proposal revision is no longer `open`, is not the latest revision, has
  expired, does not match the named `proposal_digest`, or fails re-judgement at approval.

**Operation bound and arithmetic.** One change may carry at most 128 charged operations. Every
ordinary operation charges 1; a cross-drive `move` charges 2 per row it carries (the entry and every
descendant row, any lifecycle) and is refused whole with `change_limit` above 128. The `review`
operation on a reversal or acknowledgement counts outside the bound, so a 128-operation change can
be reversed whole. At this bound, a first import of 157,516 entries requires at least
⌈157,516 / 128⌉ = 1,231 changes/events and 157,516 operation rows, all under page key
`<domain>/import`; a within-drive move of a folder holding 38,178 entries is 1 operation (one row
updated; descendants are not rewritten).

**Reversals (116.3).** `files.reverse` takes only the closed payload `{"event_id": <ULID>}` (any
other member, such as `entity_ids` or `operations`, is refused `invalid_change`; no partial reversal).
The server plans the inverse solely from the retained event's entry ops in reverse ordinal order
(carried cross-drive descendant ops and `review` ops are skipped, so the 38,178-entry within-drive
move reverses as one operation), each inverse op expecting the target op's `after_revision`:
`create` → `delete`, `restore` → `delete`, `delete` → `restore`, `replace` → `replace` with
`before_content_id`, before `size`, before `mtime_ms` (and before `mode` if recorded), and `move` →
`move` to before `parent_id`/`name`. An unknown event is refused `conflict` (`absent`, `entity_id` =
event id); an event with no entry op is refused `invalid_change`. Reversal is all or nothing (any
refusal writes nothing), and a reversal event is itself reversible (re-applying the original).
Authority: person `editor` may reverse only own events, `reviewer`/`owner` any event of the domain,
`reader` none (`forbidden`); rooted callers (agent/tool/job) may reverse only own events (`forbidden`
otherwise), and every touched location (where the entry sits now — before — and, for a move, the
parent it returns to — after) must lie inside both a `reverse_own` root and a `write` root
(`outside_roots` otherwise), taking the strictest `write` mode over those locations (`propose` →
`propose_required`; until 116.6 the server admits only `ask` for an agent and refuses others with
116.2's `mode_unavailable`, a server admission rule outside the closed set above). Where forward
would answer `not_empty` (inverse deletes a `dir` with a live child not also deleted by the inverse)
or `parent_invalid` (restored or moved-back entry would sit under an absent, deleted or non-`dir`
parent), reversal answers `conflict` (`dependency`, naming the smallest such child id or that parent
id); later edits stay `conflict` (`revision`/`lifecycle`) and another live entry now folding equal at
the move-back target stays `conflict` (`name`). An accepted reversal records `reverses_event_id` and
appends one `review` op (`entity_type` `review`, `operation` `create`, outside the 128 bound) whose
after-image is `{"id", "target_event_id", "target_delta_digest", "kind", "reviewer_actor",
"revision"}`, with its `files_reviews` row written in the same transaction. `files.preview_reversal`
is a read-only query with closed params
`{"version": 1, "event_id": <ULID>}` (`version` ≠ 1 → `unsupported_version`, other shape →
`invalid_change`) that runs inverse, authority, preconditions and final state as `files.reverse`
would for this caller, writing nothing and binding no request, returning
`{"target_event_id", "status", "plan", "code", "detail"}` with `status` `ready`, `conflict` or
`rejected`. Vectors: `inverses[]`, `reversals[]`.

**History (116.3; `change_set_id` 118.2).** `files.history` is a read-only query with closed params
`{"version": 1, "after": <decimal>, "limit": 1..=100, "filter"?: {"entity_id"?, "actor_id"?, "origin_class"?, "change_set_id"?}}`
(`version` ≠ 1 → `unsupported_version`; non-canonical decimal `after`, `limit` outside `1..=100`,
unknown member, empty-string filter value or a `change_set_id` that is not a ULID →
`invalid_change`; a `null` member is absent). It returns
`{"events": [{"event", "ops"}…], "scanned_through": <decimal>}`: events with `seq > after` matching
every given filter field (`change_set_id`: the event's own `change_set_id`, so an import run's or a
client's change set is read page by page even when other events interleave it), ascending
numerically by `seq`, at most `limit`; each item's `ops` are
ascending by ordinal (under `entity_id`, only ops of that entity); `scanned_through` is the last
event's `seq` when the page is full (`len == limit`), else `max(after, head.seq)` (`"0"` with no
head). Queries read through indexes (`files_event_ops(entity_id)`, `files_events(domain, actor_id, seq)`,
`files_events(domain, origin_class, seq)`, `files_events(change_set_id)` from `0010`; a server may
add its own), never a scan-then-filter (unlike
`graph.history`'s 1,000-position scan). The `<domain>/import` page is read like any other; an event
on a `<domain>/logs/<yyyy-mm>` page the caller is not granted is skipped (*The reserved drive's
pages*). Authority is the server's: a caller not granted the domain's `files_page` rows is refused
as for an unknown domain. A client omits `change_set_id` when it has none: a server before 118.2
refuses the member even as `null`. Vectors: `history[]` (a query's optional `caller`, by default
the domain's own person; `history-change-set`: change sets interleaved across pages, a resume
from `scanned_through` onto a multi-operation batch, combined filters and refusals). A version whose
content was removed keeps its event and operations as they were, and the answer has no member for it, since
installed clients read a page strictly: `files.old_versions` tells it.

**Two devices, one file (116.3).** When a client's `files.put` replace is refused `conflict`
(`revision`), it writes its own bytes as a new entry (`files.put` create, new ULID, the entry's
current parent, its `content_id`) named `<stem>.sync-conflict-<now_utc>-<device>.<ext>` via
`keeper_paths::conflict_name`, trying numbered ordinals `2..=1000` (`conflict_name_numbered`) until
a `name_fold` not among the parent's live children is free (`None` if invalid or none free); the
server never invents a name. Modification beats deletion: a replace refused `conflict` (`lifecycle`,
deleted by another device) is written the same way, using the plain `name` when its fold is free. A
stale delete refused `conflict` (`revision`) is dropped and the edited file stays live. Vectors:
`conflict_copies[]`, `cases: conflict-copy-two-clients`, `cases: conflict-stale-delete-refused`.

**Proposals, decisions and reviews (116.6).** `files.propose` takes
`{"proposal_id": <ULID>, "base_revision": <decimal> | null, "change": {"operations": [op…], "event_time_ms"?: <int> | null}, "reviewers": [<actor_id>…] | {"role": "reviewer"}, "expires_at_ms": <int> | null, "change_set_id"?: <ULID> | null}`
and stores private metadata (never an event, never a head move). `reviewers` is either 1 to 16
strictly ascending non-empty person actor ids each holding `reviewer` or `owner` at propose time
(else `invalid_change`, nothing stored), or `{"role": "reviewer"}` (any person holding `reviewer`
or `owner` here, judged at decide time; inbox rows are written at propose time for current holders,
and a later holder finds the revision through `files.proposals`, with no back-fill of inbox rows).
`proposal_digest` is the lowercase hex SHA-256 of RFC 8785 canonical JSON of
`{"version": 1, "domain", "proposal_id", "revision", "change", "reviewers", "expires_at_ms", "change_set_id"}`
(absent optional fields as null), each member exactly as sent; `files_proposals.change` stores the
`change` member as sent too. The proposal's `change` carries no `change_set_id` of its own (refused
`invalid_change`): the top-level one lands on the approved event. Only the proposer may revise a proposal: `base_revision: null`
creates revision `"1"` (if the `proposal_id` already exists: `invalid_change` for the latest
proposer, `forbidden` otherwise); a non-null `base_revision` creates `base + 1` and marks the prior
revision and its inbox rows `superseded` (absent base or another `proposer_actor` → `forbidden`;
base not latest, not `open`, or expired at `now >= expires_at_ms` → `proposal_stale`). `import` is
`forbidden`; a person `reader` or non-owner drive create is `forbidden`; rooted callers must pass
`write` roots (`outside_roots`), and `propose_required` and an agent's `approval_required` are
accepted here and at approval (any mode may propose).
Per-entry preconditions are judged as the write would be (roots and the naming rule included), at
propose time (refused → nothing stored) and again at approval for the proposer; staleness (non-`open`,
digest mismatch, expiry, or failed re-judgement) is terminal `rejected` `proposal_stale`, never a
rebase (expiry moves the revision to `expired`, failed re-judgement to `rejected`, both with reason
`proposal_stale`), and an approval is never a release. `files.decide` takes
`{"decisions": [{"proposal_id", "proposal_revision", "proposal_digest", "decision": "approve" | "reject"}…]}`
(person holding `reviewer`/`owner` only → else `forbidden`; 1..=128 unique `(proposal_id, proposal_revision)`
items → else `invalid_change`; sum of `op_count` of existing listed revisions > 128 → `change_limit`;
whole-list refusals change nothing). Items run in order on the manifest left by earlier items: an
absent or unaddressed revision answers item `rejected` `forbidden` without disclosing existence;
`reject` moves the revision to `rejected` (item `proposed`); `approve` commits one event (`descriptor`
`files.decide`, the decider's actor and client, `origin_class` `human`, the proposer's captured
`origin_actor`/`origin_chain`, `approval_basis` `proposal`, `proposal_id`, the revision's
`change_set_id` and job columns; head + 1 per approval, all approvals of the list landing in one
commit) and moves the revision to `approved` (item `accepted` with `event_id` and
`seq`). The list receipt mirrors the sole item when length is 1; for several items it is `accepted`
if any approved, else `proposed` if any rejected-by-decision, else `rejected` with the first item's
code (`event_id`/`seq` null), with every item in `detail`. `files.acknowledge` takes
`{"targets": [{"target_event_id": <ULID>, "target_delta_digest": <hex>}…]}` (person holding
`reviewer`/`owner` only → else `forbidden`; 1..=128 unique ULID targets; all-or-nothing: any unknown
event, digest mismatch, `files.acknowledge` event, or already-reviewed event → `invalid_change`,
nothing written) and commits one `files.acknowledge` event (`origin_class` `human`, `approval_basis`
`direct`, head + 1, no entry changes) with one `review` op (`kind` `acknowledgement`) and one
`files_reviews` row per target. Reads: `files.proposal` (`{"version": 1, "proposal_id": <ULID>}`)
returns revisions ascending by revision readable by the caller (all revisions to their proposer,
those addressed to them now to a person, else none; never a refusal); `files.proposals`
(`{"version": 1, "after"?, "limit": 1..=100, "change_set_id"?}`) and `files.unreviewed`
(`{"version": 1, "after": <decimal>, "limit": 1..=100, "change_set_id"?}`) are restricted to a
person holding `reviewer` or `owner` (`forbidden` otherwise), `files.proposals` listing open
unexpired revisions addressed to the caller ascending by row id (`next` when full) and
`files.unreviewed` listing unreviewed `agent`/`tool`/`job` events ascending numerically by `seq`
(`scanned_through` as `files.history`) from server-only `files_unreviewed` (a 116.3-era reversal
counts as reviewed through `reverses_event_id`). `files.reverse` now also writes its `files_reviews`
row, and event ownership is an approved proposal's proposer (`approval_basis.proposer_actor`) else
the event's `actor_id`; a rooted caller's reversal lands by its `write` class's mode, so an agent in
`propose` mode is refused `propose_required` and proposes the inverse instead. A direct write under
a class in `propose` mode stays `propose_required`. `apply` mode is accepted at once with
`{"basis": "grant", "grant_id", "grant_revision", "mode": "apply"}`; an agent's `apply` write and
proposal name a `context_id` and are refused by the server with `kg.sink_audience` in a
graph-labelled session until 120.2's server rung replaces R1's drive rule with Context (*An agent's
write*), and with `approval_required` (the closed code) in an untrusted session, while with the
graph switched off an agent has no context so its propose, `apply` and reversal are `forbidden`.
Envelope `job` is accepted only from a job caller whose attempt the server's registration point (one
check a jobs module registers, called inside the command's transaction; none registered → refused)
judges current, recording event `origin_class` `job` with `job_id`, `job_ordinal` and
`job_attempt_id`. Every command and read first reads the map barrier ("map not reconciled", nothing
written) then the per-domain `shadow` record (116.2's stable reason); each command's lock mode is
`shared`. The push of a propose or decide is allowed exactly the `files_reviewer` values of the
revision's reviewers and, for a decide, each proposer's `files_proposal` value, never as a read
scope. The keep-set holds an open unexpired revision's content ids, an expired one's until the grace
from `expires_at_ms`, and a rejected or superseded one's until the grace from that transition. The
files ledger is not the graph's: nothing here counts toward a graph domain's limit of accepted
changes. Server-side reasons (`kg.sink_audience`, barrier, `shadow`, `mode_unavailable`,
`hq.job.stale_attempt`, and 120.2's `approval_binding`, `release_refused` and `outcome_unresolved`)
stay outside the closed code set. Vectors: `proposals[]`, `reviews[]`,
`outcomes[]`.

**An agent's write (story 120.2, schema 17).** An agent instance changes a drive itself, in the
drive's own domain T, by the mode its grant gives the touched roots; no device carries the change
out. The session lives in a domain S, which may be T. Every way names the agent's KG1 context in
`context_id`, and the server checks **Access** (everyone who reads S may open T, and the agent's
ceiling names T) and **Context** (every reader of T reads S, the agent's memory for S and every
domain of the session's label) at the write, as at every read of another domain.

- **`ask`.** The `drive_write` call parks at `T3` in S; its `binding_digest` covers the change set,
  T and the drive, and its `approvers` are the people `files.authority` names. Once a person
  approved it, the claim holder sends one `files.*` command to T carrying the **qualified approval
  id** `<S>/<approval ULID>` (S a domain name, so the id splits at its only `/`) in
  `approval_id`. Nothing else in the request is believed: the server reads from S's rows the
  approval, its tool call (`hq.v8.call_session`), the call's name and arguments, the session's
  agent, S's current claim (holder, incarnation, epoch — equal to the context's), the approval's
  state (`approved`, not expired by the server's clock, not born of a standing grant) and the
  session's label. The `drive_write` call's arguments are
  `{"drive": <T>, "files": {"descriptor": <files.* descriptor>, "payload": <its payload>}}`:
  `args.drive` is the target domain T, and `args.files` the exact command, whose payload's
  `content_id`s are what a person's approval card shows. The command's descriptor and payload equal
  `args.files` and its domain `args.drive`. Anything else — an approval that expired before its
  first use among it — is refused
  `approval_binding` and nothing is recorded, so its holder may then mark it `expired`. T then
  rechecks, under its partition lock and the authority lock, that the decider is a member of T
  holding `editor` or above. The event's basis is `{"basis": "approval", "approval_id"}`, its
  `approval_id` the qualified id. A call under a class in `propose` mode carrying an approval is
  `propose_required`. An agent's change or reversal whose strictest covering mode is `ask` and
  whose `approval_id` is null is refused `approval_required` (a closed code): the grant alone never
  lands an `ask`-mode change, and no agent change or reversal is accepted in `ask` without a person.
  The refusal binds only changes and reversals sent as writes: an agent in `ask` may always propose
  instead, and a reviewer's approval of that proposal lands it. `files.preview_reversal` of such a
  reversal answers `rejected` with code `approval_required`.
- **`propose`.** `drive_write {propose: true}` (or a class in `propose`) becomes `files.propose`
  with the session's `context_id` and no approval; no call parks.
- **`apply`.** Accepted at once with `{"basis": "grant", …, "mode": "apply"}` only while the
  session's trust is `trusted` on the acceptance's transaction; otherwise the call asks as in `ask`.
- **A delegated child's** file mode is the stricter of its own and every delegator's, and its
  drives the parent session's ticks within its ceiling.

**The use record and three outcomes.** In T, on the acceptance's own transaction, the server keeps
one server-only use record per approval — `files_consumptions`, primary key `(origin, approval)`,
`origin` S — with its outcome: `accepted` and the event id, or `refused` and the reason decided
under the lock (a base revision that moved, the decider's role gone, Access or Context failing, a
release that no longer holds). The record is read before the binding tuple is checked: a command
naming an approval that has a record — another holder, another request id — gets the record's
outcome and writes nothing, so an idempotent retry of an accepted write returns its event id; only
a descriptor or payload that differs from the approval's call is `approval_binding`. A transport
failure is never recorded, and an `approval_binding` refusal records nothing, so nobody but the
session's current holder spends or spoils an approval. After T's commit, outside every lock, the
server's own client copies the outcome into S: the approval becomes `consumed` with `outcome`
`{"outcome": "accepted", "domain": <T>, "event_id", "release_id": <ULID> | null}` or `refused` with
`{"outcome": "refused", "domain": <T>, "reason"}`. Until then it shows `approved` with no outcome.
The target's acceptance wins over the session's clock (V8): if a holder marked the approval
`expired` in S while T committed its use, the server's own client still moves it from `expired` to
the record's `consumed` or `refused`; once T has a record, a holder may no longer mark it `expired`.
An unknown outcome (a lost reply, `outcome_unresolved`) is settled only by `files.consumption`,
never by authorising again: a record answers its outcome — an approval that expired after its effect
was accepted still resolves to the effect — and no record means no effect, so the holder may send
the command again. A refused write's uploaded body, which nothing names, is swept as every
unreferenced upload is. Vectors: `agent_writes.approval_transitions[]`.

**Releases (D-34, one file).** Where Context refuses an `ask`- or `apply`-mode write (never under
`propose`), the call may park as a release: `kind` `release` and `release_sources` the domains whose
content would leave, both as `files.authority` answers them, written once. It names exactly one
entry. Whoever decides it must hold `owner` in every source and `editor` or above in T and be a
person member of the session reading its trace; no domain that would leave may be in the graph part
of the label. T checks it all again under the lock against the map and label as they stand, and
refuses `release_refused` (recorded `refused`) if anything differs; a release used as an ordinary
approval, or the reverse, is `approval_binding`; a command naming a `job` never releases. Accepted,
the event's basis is `{"basis": "release", "release_id", "released_by_actor", "released_by_client"}`
with null `approval_id`, `origin_chain` and `context_id`; the server keeps `files_releases` (`id`,
`domain`, `drive`, `entry_id`, `revision`, `event_id`, `released_by_actor`, `released_by_client`,
`released_at_ms`, a sequence) and, by reference, `files_release_origins` (the source domains, the
session, the qualified approval, the origin chain, the context), both server-only. Reversing the
write removes the file, never the record.

**A file carries its sources.** When the server accepts a write from an agent's context it records
the graph part of the session's label at that moment — an ascending array of domain names — as the
entry's `files_entry_sources.sources` (one row per entry, `id` the entry's id, `revision` the
entry's) and the event's server-only `files_event_sources`, in the same transaction; a write that
gives an entry a non-empty set deletes every `files_facts` row of its content id there too. A
released drive domain is never recorded. A move keeps the set; a replacement from a context carries
the session's set, an edit or append the union of the file's and the session's; a person's
replacement keeps the file's set and a person's create records none. Only the server writes these
rows; `files_sources` is granted to agent instances and tools with a file class, never to a person.
A file with sources reaches a model only after KG1's admit step (`graph.admit_read`) has put them in
the session's label, whatever cache the bytes come from; a reader with no label (a tool, a job,
`hq-okf`, `hq-migrate`) is granted no byte of it and reports it left out.

**The label's drive part.** `graph.session_sources {version: 1, session}` answers
`{session, sources, drives}`: `sources` the graph part (KG1's whole rule: nothing to the web, `run`
or MCP for the session's life), `drives` the ascending domain names whose drive files the session
has read. The drive part carries no sink rule of its own; it is an input to Context and to a
release's sources.

**Reads.** Three read-only queries, `version` ≠ 1 → `unsupported_version`, any other malformed
params → `invalid_change`, and a caller they are not answered to refused `forbidden` as for an
unknown domain:

- `files.consumption` — `{"version": 1, "origin": <domain>, "approval": <ULID>}`, answered to an
  instance of the session's agent holding a file class in T: `{"outcome": "accepted", "event_id",
  "release_id"}`, `{"outcome": "refused", "reason"}` or `{"outcome": "none"}`.
- `files.authority` (M-4's read) — from an agent `{"version": 1, "context_id": <ULID>, "drive":
  <name>, "touched": [<entry id>…]}` (1 to 128 distinct ids, each an entry or a create's parent),
  from a person's device for a pending approval `{"version": 1, "context_id": null, "approval":
  <qualified id>}`. It answers `{"approvers": [<actor>…], "mode": "ask" | "propose" | "apply" |
  null, "graph_mode": null, "release": null | {"sources": [<domain>…], "audience": [<actor>…],
  "releasers": [<actor>…]}}`: who may approve the change in T (person members of the session who
  read its trace and hold `editor` or above in T), the caller's effective file mode over the touched
  roots (`null` outside them; always `null` to a person), the graph mode (`null` until the
  runtime's half is built), and, where Context refuses, the release answer — `releasers` empty when
  nobody may release. A person's device reads it only for an approval it may decide.
- `files.releases` — `{"version": 1, "after": <decimal>, "limit": 1..=100}`, answered to a person
  holding `reader` or above in T: `{"releases": [{"seq", "id", "drive", "entry_id", "revision",
  "event_id", "released_by_actor", "released_at_ms", "origin": null | {"sources", "session_id",
  "approval"}}…], "scanned_through"}`, ascending by `seq`; `origin` is given only to a caller who
  opens every source, and `null` reads "released by <person> from a domain you cannot open".

Vectors: `agent_writes[]` (qualified approval ids, the three reads' params and answers, outcome
values, release rows) and the `cases: agent-approval-*` and `cases: release-*` command cases.

**`files.freshness` and server-only tables.** `files.freshness` is a read-only query with params
`{"version": 1, "domain": <domain>}` returning
`{"last_commit_time_ms": <int> | null, "last_run": {"started_at_ms": <int>, "ended_at_ms": <int> | null, "result": "running" | "ok" | "failed"} | null}`,
answered from 118.4's server-only record. The server keeps `files_request_bindings`,
`files_event_sources`, `files_upload_grants`, `files_objects` and `files_unreviewed` server-only
(never synced); 120.2 adds server-only `files_consumptions`, `files_releases` and
`files_release_origins`, read only through `files.consumption` and `files.releases` per caller.

**Decisions 1–18.** Each design choice fixed by story 116.1 is pinned in `files.vectors.json`:

1. **Entry id and locator.** An entry's `id` is a ULID stable across renames and moves. Its
   `internal` locator text (named by a graph `Resource`, 116.5) is `files:<domain>/<entry_id>`.
   Vectors: `locators: locator-tg-entry`, `cases: move-dir-38178-within-drive`.
2. **Content id.** Plain text `sha256:<64 lowercase hex>` of the whole content, equal to the git
   LFS oid and Syncular blob id form, including the empty file
   (`sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`) and files of any
   size, never a store's multipart checksum. It is a plain-text column, never a `blob_ref`, so
   writes never enter Syncular's conversation blob space. Vectors: `content_ids: content-id-empty-valid`, `content_ids: content-id-uppercase-invalid`, `cases: code-content-absent`.
3. **Capability classes, roots and modes.** Rooted callers hold classes `read`, `write` and
   `reverse_own` in a closed list of `{roots, classes, mode}` items (114.6's `FileItem`); there is
   no domain-wide flag — reach over a drive is its root entry id in `roots`. A root is a live `dir`
   id matched by walking `parent_id` (so it follows renames and moves); an empty `roots` list covers
   nothing. Modes are `ask` > `propose` > `apply` (strictest wins over touched locations); defaults
   are `apply` for tools and jobs, `ask` for agent instances; the mode comes from the grant, never
   the request (unknown mode → `unknown_mode`). `propose` refuses direct writes and reversals with
   `propose_required`; reversal lands by the `write` class's mode while `reverse_own` gates whose
   effects may be reversed. `narrower_or_equal` requires the same domain and, for every given item,
   a held item whose roots contain all given roots, classes ⊆, and mode no less strict. No grant
   hand-over is built here (120.2 adds delegated contexts). Vectors: `default_modes: default-mode-agent`, `modes: mode-auto-unknown`, `inside: inside-xf-in-x-after-rename`, `inside: inside-nxf-in-x-after-recreate`, `narrower: narrower-looser-mode-apply`, `cases: roots-agent-apply-sh`, `cases: roots-agent-mixed-apply-and-propose`, `cases: roots-agent-empty-roots`, `cases: roots-agent-reverse-own`.
4. **Retained versions (option (c)).** `before_content_id` and `after_content_id` on
   `files_event_ops`, together with `content_id` on every `files_entries` row whatever its lifecycle
   (and 116.6's `open` proposals), form the files sweep's keep-set. An event exists forever, with no
   history purge (as KG1), and a version stays reversible for as long as its content is there. **Amended
   by D-76:** a content was kept forever too, and still is unless the domain's owner has old versions
   removed a time after they were replaced (*Which old versions may go*). Beside them the sweep deletes
   only unreferenced uploads after grace. Vectors: `cases: replace-then-reverse-earlier-bytes`, `cases: move-dir-38178-reversed`.
5. **Tree and directory moves.** Entries store `parent_id`, `name` and `name_fold` under scope
   `drive_key` (`<domain>/<drive>`), with no `path` column. A within-drive move updates one row
   without touching descendants' revisions; a cross-drive move charges 2 per carried row (any
   lifecycle) and is refused whole above 128 with `change_limit`. A drive is created by one `create`
   (`kind: "dir"`, `parent_id: null`, stored `parent_id = id`, `drive_key = <domain>/<name>`) by an
   owner, the admin path, or import op 0; `.keeper-logs` is refused `reserved_name` to all but the
   admin path, whose create lands with basis `direct` and origin `human` under the operator's actor.
   **The reserved drive is outside every ceiling (story 121.2):** a root inside it covers nothing, so
   no agent, tool or job reads, writes, lists or is granted bytes of it whatever its grant names
   (`outside_roots` for a change; the server answers a read as for a drive outside the roots).
   Among persons only the domain's own person (`domain_person: true`, the accounts map's
   person→domain binding) reads, lists, is granted bytes of or changes it; any other member,
   `owner` included, gets it as a drive outside their access (`forbidden` for a change; ruling
   O-121.2-READERS-1). The operator reaches it only through the admin path.
   Vectors: `cases: logs-*`, `inside: inside-log*`, `inside: inside-logs-*`. A root is
   excluded from its own listing and children's fold lookup; deleting a non-empty root is refused
   `not_empty`, and deleting an empty root removes it from `files_head.drives` while keeping the
   deleted row. Vectors: `cases: move-dir-38178-within-drive`, `cases: move-dir-38178-across-drives`, `cases: move-small-across-drives`, `cases: drive-create-owner`, `cases: drive-delete-empty`, `cases: drive-import-op0-accepted`.
6. **Deleting a non-empty directory.** Refused with `not_empty` — there is no silent cascade. The
   caller deletes the children in the same change (or an earlier one). Vectors: `cases: drive-delete-non-empty`.
7. **Imported file `mtime_ms`.** An imported file's `mtime_ms` is its import event's `event_time_ms`
   (the git commit time); a person's `create`/`replace` may carry its local `mtime_ms` or null; a
   `dir` always has null `mtime_ms`. Vectors: `cases: import-mixed-ops`.
8. **Event replication and paging.** Which event pages a device holds is deferred by name to 119.5.
   Decided now: every `files.import` event and its operations sit under page key `<domain>/import`
   (never a calendar month), read on demand through `files.history`, and `files_reviews` (116.6) is
   scoped by its event's `page_key` rather than with `files_head`. Vectors: `page_keys: page-key-import`, `cases: import-mixed-ops`.
9. **Media type (option (b)).** Derived by the server from the entry name's extension alone via
   `files.media-types.json` (`default: "application/octet-stream"`), using the ASCII-lowercased text
   after the last `.` when that `.` is not the first character (`dir` is null), and recomputed on
   every rename. Stored types are labels: served responses remain clamped as `served_mime` clamps
   attachments, so no stored type makes a file run as a page. Vectors: `media_types: media-img-heic-upper`, `renames: rename-md-to-pdf`, `cases: media-types-and-rename-recompute`.
10. **File `mode`.** Takes `normal` or `executable`. `create` defaults to `normal`; `replace`
    keeps the existing mode unless given; `move` keeps it; a `dir` is always `normal` (`executable`
    → `invalid_change`). `files.import` maps git `100644` → `normal` and `100755` → `executable`
    (anything else → `invalid_change`). Story 118.3 compares `mode`; it never makes a webview run a
    file. Vectors: `git_modes: git-mode-executable`, `git_modes: git-mode-symlink-refused`, `cases: mode-create-and-rename-preserve`.
11. **`files.import` shape.** Accepts `operations` (`create` dir/file, `replace`, `move`, `delete`),
    each carrying `provenance: {"drive", "commit", "path"}` (kept in server-only records; refused
    on other commands) and `git_mode` on file creates/replaces (no `mtime_ms`). Writes `descriptor:
    "files.import"`, `origin_class: "import"`, `approval_basis: {"basis": "import"}`, page key
    `<domain>/import`, required `event_time_ms` and `change_set_id` (shared across a run), under the
    same 128-op bound. Sent only by the import identity; its operation 0 may create its drive.
    Vectors: `cases: import-mixed-ops`, `cases: import-from-person-forbidden`, `cases: drive-import-op1-forbidden`.
12. **Reserved fields, sources and Syncular 0.97.0 confirmation.** Envelope `job` is reserved and
    refused `reserved_field` from anyone but a job caller; `approval_id` is refused
    `reserved_field` from anyone but an agent instance, which names a qualified approval with it
    (120.2); `context_id` is refused `reserved_field` from person, tool or import and required
    from an agent instance (null → `forbidden`). `files_entry_sources` and server-only
    `files_event_sources` are written by the server alone (120.2, *A file carries its sources*),
    and any `sources` member of a request is refused `reserved_field`. A release (120.2) covers
    drive sources only and keeps its record server-side (`files_releases`, `files_release_origins`
    via `files.releases`).
    Re-read at `@syncular/server` 0.97.0 (115.6's release): rows reach a client only through
    `requested ∩ allowed` per unit and the host's `resolveScopes` (`dist/scopes.d.ts:2,23`;
    `dist/admin.d.ts:223-260` `scope-denied`), scope columns change only via `rescope`
    (`dist/push.js:215-231`), there are no trusted prefix or range scans (`README.md:418`), and
    `schemaWindow` (`dist/context.d.ts:121`) serves older schemas — so a person is never allowed
    `files_sources` and its rows never reach a person's device (116.2 acceptance 16 proves it).
    Vectors: `cases: reserved-person-context-id`, `cases: reserved-approval-id`, `cases: reserved-job-ref`, `cases: reserved-op-sources`, `cases: roots-agent-null-context`.
13. **Acceptance metadata and list receipts.** `approval_basis.basis` is `direct`, `approval`,
    `proposal`, `grant`, `release` (whose synced event row carries null `approval_id`,
    `origin_chain` and `context_id`; any set is `reserved_field`) or `import`. `origin_class` is
    `human`, `agent`, `tool`, `import` or `job`. Frozen columns include `origin_actor`,
    `origin_chain`, `context_id`, `approval_id`, `proposal_id`, `job_id`, `job_ordinal` and
    `job_attempt_id` (job columns all null unless `origin_class` is `job`). `files_event_ops` uses
    `entity_type` `entry` | `review`, with the review op outside the 128-op bound. For 116.6's
    multi-item `files.decide` and `files.acknowledge` (list receipt, H-13), the server writes one
    `accepted` receipt with null `event_id`/`seq` and an ordered per-item result array in `detail`,
    atomic as a commit and per-item in effect. `files.start_removal` changes no entry, so it too writes an
    `accepted` receipt with null `event_id`/`seq`, and no event. Vectors: `event_rows: event-basis-direct` … `event-basis-import`, `event_rows: event-origin-job`, `event_rows: event-acknowledge-review`, `event_rows: event-release-with-origin-chain`, `cases: change-at-bound-reversed`.
14. **Names.** English ASCII lower snake case; `id` primary key on every files table; KG twins share
    column names (`descriptor`, `actor_id`, `client_id`, `origin_class`, `recorded_at_ms`,
    `entity_type`, `entity_id`, `operation`, `before_value`, `after_value`, `author_actor`,
    `author_client`), keeping `domain` and `seq` for this module. Renames from earlier drafts:
    `root`/`tree_key`/`files_tree` → `drive_key`/`files_drive`; `path` → `parent_id` + `name` +
    `name_fold`; `last_event_id` → `updated_event_id`; `last_seq` → `updated_seq`;
    `actor`/`client`/`origin`/`command`/`created_at_ms` →
    `actor_id`/`client_id`/`origin_class`/`descriptor`/`recorded_at_ms`; `job_effect` →
    `job_id`/`job_ordinal`/`job_attempt_id`; `entry_id`/`before`/`after` →
    `entity_id`/`before_value`/`after_value`. Vectors: `event_rows: event-unknown-origin-class`, `cases: code-unsupported-version`, `cases: code-idempotency-mismatch` (every refusal code has a vector: `keeper-files-api` test `every_refusal_code_has_a_vector`).
15. **Changed fields in `files_event_ops`.** `before_value` and `after_value` record changed fields
    only: `create` sets before `null` and after the full row (`kind`, `drive_key`, `parent_id`,
    `name`, `name_fold`, `content_id`, `size`, `media_type`, `mtime_ms`, `mode`, `lifecycle`);
    `replace` records `content_id`, `size`, `mtime_ms` always and `mode` if changed; `move` records
    `parent_id`, `name`, `name_fold` always, `media_type` if changed, and `drive_key` if changed
    (carried cross-drive descendant ops record `drive_key` only); `delete` and `restore` record
    `lifecycle`. `before_content_id` and `after_content_id` hold the file's content id before and
    after (both set on move/delete/restore of a file; null for dirs). Vectors: `cases: tree-rename-same-media`, `cases: mixed-change-and-reverse`.
16. **Parent row, directory nulls and re-creating a deleted name.** A child change never writes its
    parent's row. A `dir` has null `content_id`, `size`, `media_type` and `mtime_ms` and no derived
    totals. The fold lookup filters by `lifecycle = 'live'`, so a deleted entry does not hold its
    name. Re-creating a deleted name creates a **new** entry beside the deleted row, which stays
    `deleted`; restoring that deleted row later while the name is taken is refused `conflict` with
    precondition `name`. Vectors: `cases: tree-two-creates-parent-unchanged`, `cases: tree-create-beside-deleted`, `cases: tree-list-path-and-dir-fields`.
17. **One change command and change sets.** `files.change {operations: […]}` carries mixed operation
    kinds in one atomic event; `files.put`, `files.move`, `files.delete` and `files.restore` are
    one-operation shorthands. Callers may attach a ULID `change_set_id` to group related changes and
    proposals while each change remains atomic on its own. Vectors: `cases: mixed-change-and-reverse`, `cases: mixed-change-stale-revision-atomic`, `cases: mixed-change-set-id-grouping`.
18. **`files_facts` (created by 122.6, schema 15).** Keyed by `(content_id, extractor,
    extractor_version)` with primary key `id` = `<content_id>/<extractor>/<extractor_version>`.
    The row carries no trust mark (untrusted-path labelling is applied on read, never stored — one
    row serves both trusted and untrusted paths). Extraction is modular (J-4): adding an extractor,
    media type or key is a new version of the extractors' data file, never a migration. The rest
    is *What a file says about itself* below. Vectors: `facts_reserved: facts-reserved-shared-content-two-paths`.

### Which old versions may go

D-76 amends decision 4. A domain's owner may have the server remove the contents of old versions a time after
newer ones replaced them. **What is removed cannot be brought back**, so the rule stands here, and whatever is
missing, broken or not understood keeps the version. `keeper-files-api::retention` is keeper's copy of the rule and
`files-retention.vectors.json` pins it.

**A version** is a content a file held until an operation gave the file other bytes: a `replace`, whichever command
brought it, a reversal among them. A move, a deletion, a restore and a `replace` with the same content, as when only
the mode changes, are revisions within a version. So it stands from the revision that gave the file its content
(`first`) to the `before_revision` of the operation that ended it (`last`), and a file that held A, then B, then A
and then C had three old versions. `retention::past` reads them from every operation on the file, and `histories[]`
pins it.

**The setting.** `drive/versions.toml` of the domain's shared configuration (*Settings*):

```toml
version = 1
keep_days = 90      # 0 keeps everything; else 30, 90, 180 or 365
scope = "media"     # audio and video; "all" is every file
```

- The domain's own document wins whole over the general domain's. If the domain has one that cannot be read or
  followed, the general one does not stand in for it: nothing is removed until it can be.
- With a document in neither domain nothing is removed. keeper then offers 90 days and `media`. The document itself
  has no defaults: one that leaves a key out is refused.
- **Folders with days of their own.** A connection's `keep_days` (*Settings*, D-56) enters the setting as
  `folders`: `[{"path": <its target>, "keep_days": 0–3650 | null}…]`, ascending by `path` in byte order, each
  folder once by its fold. Of several folders that hold a file the deepest decides. 0 keeps everything there, and
  `null`, from a connection that says none, leaves the folder to the drive's own days and scope. Folders count only
  beside a document whose `keep_days` is not 0.
- **A folder's days are for what its connection brought there**, every kind of file, because the source has the history.
  A version that a person or an agent wrote there goes by the drive's own days and scope, like any other file, but
  never sooner than the folder's days: a folder that keeps more keeps theirs too. Where nobody can tell who wrote a
  version in such a folder, it is kept.
- `folders` is left out only where the domain has no `connections/…` document. A server that finds one and does not
  follow it, or cannot, has no setting to go by: that one may be what keeps something. `versionsLayers[]` in
  `settings.vectors.json` pins the setting that a domain's documents make.

**The keep list.** A version is **kept** when any line holds, **due** when none does, and **removed** when its
content is gone.

1. Its days are not over. They run from the latest of the four moments below. At 90 times 24 hours after it exactly
   the version stays, and a millisecond later it is due.
2. Its file is outside `scope`: with `media`, every file whose media type is not `audio/…` or `video/…` now. This line
   does not hold for what a connection brought into a folder with days of its own.
3. A name in `keeper:versions` (*Modules and priorities*) points at a revision from its `first` to its `last`. Names
   are read from every node whose `$locator` names the file, whatever the node's lifecycle: the row of
   `kg_file_refs` leads to one of them alone.
4. An entry of the domain holds the same content now, live or deleted, in whichever drive.
5. A proposal that is open, or ended less than the sweep's grace ago, names the content. So does an upload that was
   completed, or answered `{present: true}`, less than that ago (*Objects in parts*): its sender counts on it.
6. Another version in the domain that is kept has the same content.
7. The file lies now under `files/legal` or `files/records`, or under `20-legal` or `20-records`, as a drive calls
   them until it is reshaped: folders at the top of the drive, names compared by their fold. A folder with days of
   its own changes nothing here.
8. Its file is deleted. A deleted file and its versions are not this setting's concern.
9. It lies in the reserved drive `.keeper-logs`.
10. A fact this rule needs is absent, null or of an unknown value.
11. `files.unreviewed` lists an event on the file, or on a folder it lies in. What an agent, a tool or a job did can
    be taken back until a person accepts it, and that needs the version.

**When the days begin.** No version goes that was not listed for all its days. A file that comes under the rule late,
because it is moved into its scope, gets a name of a type in it, is restored, or because the setting is widened, has
all its days from then on. The days of a version run from the latest of these moments, each a server's
`recorded_at_ms` or its own clock, never `event_time_ms` or `mtime_ms`:

- **`replaced_at_ms`**, the event that ended the version.
- **`placed_at_ms`**, since when the file lies where it does under the name it has. It is the latest of the events
  of the file's own `create`, `move` and `restore` operations in `files_event_ops`, and of the event that
  `updated_event_id` names on each folder above it, up to the drive's root: an operation on a folder is a change of
  its place, its name or its life, and none on a file in it touches the folder's row. Any move counts, also one from
  a place in the scope to another, since what a file was before a move is not judged. A file lies at least under its
  drive's root, so where no folder was found the moment is not known; nor is it where an event of the file is older
  than the one before it, because a clock was wrong.
- **Since when the setting covers the version as far as it does now.** `config_values` holds only the last write of a
  document, and nothing of one that was taken away, so the server writes down, in a table of its own, each setting the
  domain went by and since when: `settings`, `[{from_ms, setting}…]`, the present one last. The moment is the
  `from_ms` of the first setting of the unbroken run, up to the present one, in which each keeps such a version (at
  that path, of that type, brought or not) as many days as the present one or fewer. More days, or a change that
  concerns other files, begin nothing again; fewer days, a wider scope, a first setting and one that was away for a
  while do.
  - `from_ms` is the server's clock as it writes a setting down, before it lists or removes anything by it, never the
    time of a document, and always later than the one before.
  - A document that cannot be followed is written down at once, as a null `setting`, and so is one that could not be
    read for a day. One that the server only fails to read for the moment is no change: nothing is removed then, and
    nothing is written down.
- **`listed_at_ms`**, since when the server lists the content: it is a fact of the content. When nothing but its days
  keeps a content, the server writes down since when, in a table of its own, and takes that back as soon as another
  line holds. So a version that a name, a proposal, a change nobody had accepted or a closed graph kept for long has
  all its days once that ends. A fact that cannot be read keeps the version and takes its note back only after a day,
  so an hour in which the graph was closed begins nothing again. Without a note the days begin now: such a content is
  listed, and never due. Every sweep brings the notes up to date before it removes anything.

One of the first three that cannot be read is a missing fact, and the version is kept.

The rule judges a content with every version of the domain that has it, because one that is kept keeps the bytes
for all. Its facts, beside `settings`:

| fact | what it is |
| --- | --- |
| `held` | whether an entry of the domain holds the content now, live or deleted |
| `proposed` | whether line 5 holds |
| `removed_at_ms` | when the content was removed; null while it is there. The only fact whose null is an answer. A time before one of the versions ended is an old record: the bytes came again since |
| `listed_at_ms` | the last of the moments above; null where there is no note |
| `versions` | every version in the domain that has the content, each with the facts below; null when one cannot be read |
| `drive`, `path` | where the file lies now, the path in its drive with no `/` before it; null unless it was read up to the drive's root |
| `media_type`, `lifecycle` | the entry's, now |
| `revisions` | `{first, last}` |
| `replaced_at_ms`, `placed_at_ms` | the first two of the moments above |
| `brought` | whether a connection's runner brought the version to where its file lies now: the event of its `first` has `origin_class` `tool`, its `actor_id` is a tool identity of the kind `connection` (*Settings*), and it is no older than `placed_at_ms`. False for any other sender, a person who reversed the runner's change among them, and once the file was moved: another connection's folder may be the one it came to. Null when that event cannot be read or the identity's kind is not known. Needed only in a folder with days of its own |
| `named` | the revisions named by every node of line 3; null when one of their lists cannot be read or has another shape, and while the domain's graph is closed |
| `unreviewed` | whether line 11 holds |

**Delete only what is `due`.** A content that is gone is `removed` wherever its file lies now. If the bytes are there
although a record says that they were removed, because a sweep was stopped or they were uploaded again, judge them
as if there were no record, and take the record back when they are kept.

**The start.** While the domain's owner has not started the removal, the server lists what is due and removes
nothing. A start is for the setting the owner was shown and holds for as long as the setting covers no more: more
days, or a smaller scope, go on. It ends with fewer days, a wider scope, a folder whose days let go what stayed
before, and a setting that keeps everything or is gone: from then on the server lists again. After a change that
covers no more, the start is for the setting as it is then (`retention::still_started`, `starts[]`), so days that
rise and later fall again are listed again.

- A change is one of the domain's document, of the general domain's for every domain that goes by it, or of a
  connection. The server reads the setting, the start and the facts anew in the transaction that takes each batch
  of contents, not once for a sweep, so `keep_days` 0 stops a removal that is under way.
- Each domain is started by its own owner, for its own drives. keeper sends the start only at that person's press in
  its own window, never for a program that asks, and never keeps it to send later.
- A database that was restored from a backup has no start and no note of what was listed, and writes its setting down
  anew: names given after the backup are not in it.

**The two calls.**

- `files.old_versions` is a read-only query, `{"version": 1, "after"?, "limit": 1..=100, "entity_id"?}`, answered to a
  person at `reader` or above (`forbidden` otherwise): `{"setting": {"keep_days", "scope", "folders"?} | null,
  "layer": "drive" | "general" | null, "state": "off" | "listed" | "started", "now_ms", "due": {"count", "bytes"},
  "waiting": {"count", "bytes"}, "versions": [{"entity_id", "revision", "content_id", "size", "replaced_at_ms",
  "due_at_ms", "removed_at_ms"}…], "next"}`.
  - `layer` says whose document speaks. A `layer` with a null `setting` is a document, or a connection's, that
    cannot be followed. `state` is `off` without a setting and with `keep_days` 0.
  - `versions` are those that are due and those that wait: nothing keeps them but their days. With `entity_id` they
    are that file's alone, its removed ones too, and so are `due` and `waiting`. The due ones come first, then those
    that wait, then the removed, in each the largest first, then by `entity_id` and `revision`.
  - `revision` is the version's `first`. `due_at_ms` is the last moment its content is kept for days alone, those of
    the version that stays longest (`retention::due_at_ms`). `now_ms` is the server's time: a version is due when it is
    past `due_at_ms`, and waits before. A removed one has no `due_at_ms`, and `removed_at_ms` is null for the others.
  - `count` counts versions, and `bytes` each content once: what the removal frees.
  - `next` is null on the last page, else what the next page's `after` is, as it was given.
  - A version that only events on a `logs` page name is neither listed nor counted for a caller who is not granted
    them (*The reserved drive's pages*, `rules::holds_version`).
- `files.start_removal` has the envelope of every `files.*` command and as its payload the `setting` its sender was
  shown, `folders` too. It is judged in *Evaluation order*. A payload that is no setting, or one with `keep_days` 0,
  is `invalid_change`; anyone but a person who is `owner` of the domain is `forbidden`; and any other setting than the
  present one is `conflict` with `{"precondition": "setting"}`. It writes a receipt and no event.

**After a removal** no row changes: the history says who, when and how large, as before. A change or a reversal that
names the content is refused `content_absent`, with the reason and the time (*Refusal codes*) for a caller who could
have read the version (`rules::holds_version`) and without them for anyone else. A download grant for it is answered
as for an id the domain does not hold. The same bytes uploaded again are taken like new ones, and the content is
there again. What a backup holds lives as long as the backup does.

*Known limits.*

- A name given on a device that is not connected keeps nothing until the server has it, and a node that is pointed at
  another file takes its names with it.
- A reversal is whole or not at all, so an event of many files cannot be reversed once the content of one of them is
  removed. The others are brought back one by one.
- A server whose clock runs ahead calls versions due too early.

### Marked private

A note is marked by the tag `private`, or one below it (`private/client`), after a tag's normal form: in its
properties, in its text, or on its node. `keeper-graph-protocol::private` is the one rule, and
`private.vectors.json` pins it.

- **In the properties:** `tags` and `tag`, a list or one line; a line is taken apart at commas and spaces. The
  whole block may stand further in. A comment (`# so`) says nothing; a tag written with its sign (`#private`)
  counts also where YAML would take it for one.
- **In the text:** `#private` where a tag may begin, also after a bracket, a quote or a sign of markup. Not in a
  code span, nor in a block of code that is closed; not in an address (`page#private`, `[x](#private)`), and not
  escaped (`\#private`).
- **`unknown`** is the answer when the properties cannot be read as far as the tags go: a block, a list or a
  quote that never ends, a line that stands less far in than the first, a reference, a merged key, a block of
  text, an escape in a quoted tag or key. A text that is no UTF-8 or was not read whole is
  `unknown` as well; that is for the reader to say, not for the rule.

A window shows the mark for `private`. Whoever hands a text on does so for `open` alone.

### Whose text in `inbox` an agent may read

**Zones.** What comes from outside a drive's readers is outside content by the folder it lies in, whoever
wrote it. Seven globs are zones in every drive (`DEFAULT_UNTRUSTED` in `keeper-files-api`): `00-inbox/**`,
`70-comms/**` and `recordings/**`, and in a reshaped drive `inbox/**`, `messages/chats/**`,
`messages/contacts/**` and `messages/archive/**`. `messages/agents/**` is none. A drive's `_drive.toml`
adds globs of its own under `[integrity]` and never takes a zone away. Vectors: `untrusted[]` in
`files-facts.vectors.json`.

**A saved panel is outside content by its name.** An agent's panel a person saved is the person's file and the
agent's text, so its author says nothing of it. It is outside content for every agent: in every folder, in every
domain, whoever wrote it and whatever its node says. The name alone tells one, in three steps:

1. Take the file's own name, what stands after the last `/` of its path, and fold it as the drive does
   (`name_fold`).
2. It ends in `.json` or in `.md`.
3. Somewhere in it stands `.panel`, and the character right after that is not one of `a` to `z` or `0` to `9`.

So one saved state (`Trip.panel.json`), the page keeper writes about a panel (`Trip.panel.md`) and every copy of
either are told, whoever made the copy: `Trip.panel.sync-conflict-….md`, `Trip.panel.outside.md`,
`Trip.panel (2).md`, `Trip.panel evening.md`, `before.panel.json.md`. `panel.md`, `side-panel.md`,
`solar.panels.md`, `graph.panel.tsx` and `Trip.panel.txt` are ordinary files, and so is what lies beside a saved
panel or in a folder of such a name.

- **Where it is asked.** Inside the question of a path and a drive's globs (`keeper-files-api::drive_file::is_untrusted`),
  whatever globs that is given, so whoever asks it needs no second one. In `inbox` such a file is outside content
  with all four conditions below fulfilled. `untrusted[]` in `files-facts.vectors.json`, and `cases[]` and
  `outside_content[]` in `outside-content.vectors.json`, hold every name above.
- **Its node.** Where keeper puts such a file on the map, the node is marked `okf:integrity` `untrusted` and has no
  description, tag or link from the text. After a save keeper makes the nodes of a panel's folder, its page and the
  saved state, as the person's own change (D-125): the title is the name the person gave, `okf:type` is `Panel` for the
  folder and the page and `Panel state` for a state, and `okf:links_to` leads from the page and the state to the
  nodes the person was shown at the save, without a property. The import takes such a node over as it is, and goes on
  giving a file that has none its fixed title and no links. A variant of such a file has the mark, whatever it is called.
- **The second sign.** The node goes with its file through a rename, so a file whose node says both, `okf:integrity`
  `untrusted` and one of these two types, is outside content under any name. The type alone is what a page may say of
  itself: a person's note of the type `Panel` is theirs. Whoever goes by the mark alone, as keeper's own readers do, tells
  more files so and none fewer, and takes the mark of a folder for all that lies in it.
- *Known limits.* A person who gives the file quite another name (`Trip.md`) before its node stands takes the rule away.

**In `inbox` trust follows the author (D-59).** `00-inbox/**` and `inbox/**` are one zone until every drive is
reshaped. A file in it is **the person's own text** when all four hold. In every other case, and whenever
one cannot be read, it is outside content.

1. The domain is a personal one, and the person meant is its own person.
2. It is a file of the media type `text/markdown` or `text/plain`.
3. Its active node carries `keeper:written` with the value `true`. Only keeper's own editor sets it, at the
   person's hand (*Modules and priorities*).
4. Every accepted operation that ever gave it bytes was that person's own: `origin_class` `human`, basis
   `direct`, their `actor_id`. A proposal a person approved is not their own text, because its bytes are the
   proposer's.

`keeper-files-api::outside::judge` answers `own` or `outside` from these facts, and `cases[]` in
`outside-content.vectors.json` pins every answer. A fact that is absent, null or of an unknown value is a
condition that fails, so a reader that cannot read one leaves it out and never guesses.

| fact | what it is |
| --- | --- |
| `path` | where the file lies in its drive now; null unless it was read up to the drive's root |
| `untrusted` | the drive's own list of globs, with or without the zones: `[]` when its `_drive.toml` adds none or the drive has none, null when that file cannot be read or parsed |
| `domain` | `{kind, person}` from the accounts map, `person` the actor id of the one a personal domain belongs to |
| `media_type` | the entry's |
| `node` | `{lifecycle, written}` of the node `kg_file_refs` names for the entry, `written` its `keeper:written`; null when there is none. The row goes on naming an archived node, whose mark counts for nothing |
| `writes` | `{origin_class, basis, actor_id}` of the event of each `create` and `replace` of the entry in `files_event_ops`, from its first on, an import's, a decided proposal's and a reversal's among them; null when any cannot be read, or the first is no `create`. A `move`, `delete` or `restore` gives no bytes |

- **Where `inbox` begins.** At every door the folders' names decide as the drive compares them, by their fold,
  so `Inbox/` is the inbox, and a path that was not read up to the drive's root counts as in it. `judge`
  itself reads the globs literally and vouches for nothing in such a folder.
- **Another glob wins.** Where any other glob of the drive matches the path too, the file is outside
  content. A glob that is exactly one of the two inbox zones is the zone, not a drive's addition: keeper
  wrote it into `_drive.toml` itself. Any other spelling of it (`inbox/`) is the drive's own word.
- **It is asked of a file in `inbox` alone.** Elsewhere the folder decides, and to such a path the function
  answers `outside`: it vouches for nothing it was not made to judge. Filing ends it: a filed file is
  judged by the folder it then lies in. A file under the `target` of a connection that is not trusted stays
  outside content whatever is said here (*Settings*).
- **Only that person's words are vouched for.** `own` means text of the domain's own person, whoever's agent
  asks. A group's drive has no person of its own, so there everything in `inbox` is outside content.
- **The answer is for now.** The facts are read together with the bytes or the row they speak for. A save by
  somebody else, a mark taken away, a move and a change of `_drive.toml` or of the domain each change it, so a
  reader that keeps a copy asks again.
- It speaks of the file's text. A node's title, description and tags are taken as those of a note elsewhere.

**A file anywhere in a drive.** For an agent's download grant one question covers every folder:
`outside::outside_for_an_agent` asks `judge` for a saved panel and for a file in a zone or under a glob of the
drive, and calls no other file outside content. The names of every zone's folders are compared by their fold,
and a path or a list that could not be read is outside content. `outside_content[]` pins it. What a connection
says of its folder the function does not know: the server adds it (`keeper-settings-api::connections::untrusted`).

*Known limits.* A program that writes into the person's own folder on their computer acts as that person, as
in every other folder. What a person pastes into a note of their own is theirs, as if they had typed it.
Filing a file clears its old versions with it, whoever wrote them. And the path of the person's own text
names the folders it lies in, whoever named those.

**What is withheld.** A walk row (`graph.outline`, `graph.neighbours`) of an outside file in `inbox` says three
things of its node: `id`, `kind` and the title `outside content`, whoever gave the node its title. Every other
member is there, as the strict row wants it, and says nothing: `description` null, `cut` false, `tags`
empty, `more` false, `okf:importance` null, `drive` and `path` null, no `generated`, and beside them the
`entry`'s id, its `lifecycle` and `withheld` `outside content` (`walks.rows[]`,
`outline_resource_outside_content_title_withheld`; in the other zones a title the graph vouches for stays, as
in `outline_resource_outside_content_trusted_title`). A folder below `inbox` is nobody's text either, since
an upload brings its folders with their names: its row has the title `outside content` and no description
and no tags too (`outline_collection_in_inbox_title_withheld`), but for `new`, `progress` and `review` directly
in it. An edge that starts at such a file carries no `okf:predicate`, because that is the file's own wording.
A reader that gives an agent whole files, as an agent's context does, leaves the file and its node out, as if
neither existed. The person's own text an agent gets at all three doors, the walk, its context and a download,
like a note elsewhere.

### What a file says about itself

Story 122.6. An image's size and capture time, a recording's length, a PDF's pages, title and
author: what a file's own bytes say, one derived row per content and extractor version, in no
ledger. A fact is never an event, never moves a head, never touches a graph table and spends none
of the graph's budget (G-26); like the notes index it is disposable (D-21).

**The row.** `files_facts`: `id`, `domain`, `facts_key`, `content_id`, `extractor`,
`extractor_version` (an integer), `media_type` (decided by the file's signature, never its name),
`status` (`extracted` | `not_extracted`), `reason` (null when `extracted`; `unsupported_type`,
`byte_budget`, `time_budget` or `unreadable`), `facts` (the closed keys of the extractor's version,
at most 4 KiB of canonical JSON; null unless `extracted`), `bytes_read`, `extracted_at_ms` and
`job_id`. `status`, `reason` and `bytes_read` are written only by the command. A content no
extractor reads gets a **marker**: extractor `sniff` version 1, `not_extracted`,
`unsupported_type`, its media type kept so a later extractor finds it.

**The scope.** `files_facts` on `facts_key`: `<domain>` for every row a reader may hold,
`<domain>/none` for a marker. A person at `reader` or above is granted `<domain>` (never `'*'`,
never from membership alone); the `files.extract` kind's own tool identity both values for a
domain its ceiling names; no agent instance or other tool either value, and the service client's
`'*'` grant holds neither. keeper on macOS and Linux and `keeper-cli` subscribe `<domain>` for each
domain whose drives they list; the phone does not, and no device subscribes `<domain>/none` (M-12).

**The data file.** `files-facts.json` names per extractor and version its media types, its budget
family and its keys with type (`integer` with `min`/`max`, `text`, `boolean`) and bound. A text
value is at most 256 bytes, or cut at a character boundary at most 256 bytes long and written
`{"text": …, "cut": true}`. The first key set: `image` (`width`, `height`, `orientation`,
`captured_at` as written, `camera_make`, `camera_model`), `audio` (`duration_ms`, `container`,
`codec`, `sample_rate_hz`, `channels`), `video` (`duration_ms`, `container`, `width`, `height`,
`video_codec`, `audio_codec`, `captured_at`), `pdf` (`page_count`, `title`, `author`,
`created_at`, `pdf_version`, `encrypted`). No key holds a location. Adding an extractor: (1) an
entry with vectors in a keeper contract rung, (2) a module behind keeper-hq's extractor interface,
(3) a re-pin, (4) `files.extract` with `extractor: <name>`, or the next ordinary pass. A reader
skips an extractor or version it does not know, and fails nothing.

**`files.record_facts`.** The envelope is the files commands' with `context_id`, `approval_id` and
`job` null; the payload `{job_id, attempt_id, upserts: [{content_id, extractor,
extractor_version, media_type, status, reason?, facts?, bytes_read}…], deletes: [<id>…]}`, at most
100 rows. `facts::record` in `keeper-files-api` is the reference rule, in this order: `version` ≠ 1
→ `unsupported_version`; a non-null `context_id`, `approval_id` or `job` → `reserved_field`; a
malformed payload → `invalid_change`; not the current attempt of a `files.extract` job of this
domain → `stale_attempt` (keeper-hq: `hq.job.stale_attempt`); no row → `invalid_change`, past 100
→ `change_limit`; an upsert whose extractor, version, media type, status, reason or facts its data
file entry does not admit → `invalid_change` with `{row, reason, key?}`; two upserts of one content
and extractor (whatever their versions) → `invalid_change` `duplicate`; a marker and a real
extractor's row for one content in one call → `invalid_change` `marker_beside_facts`; a content no
live entry of the domain holds → `content_absent`; a content any live labelled entry holds (its
`sources` set, H-11) → `content_labelled`; a content a newer version of the same extractor holds →
`conflict` (`precondition: version`); a marker for a content a real extractor's row holds →
`conflict` (`precondition: facts`); a delete of a row whose content a live unlabelled entry still
holds → `invalid_change` `{delete, reason: "held"}`. The first failing check decides, and the
per-row checks run in three passes, each row by row in payload order with every check of one row
before the next row: first the call's own upserts (the data file's admission, then `duplicate`,
then `marker_beside_facts`), then the upserts against stored rows (`content_absent`,
`content_labelled`, `version`, `facts`), then the deletes. So `[ok, a duplicate of it, a malformed
row]` is refused at row 1 as `duplicate`, and a malformed row is refused before an earlier row's
absent content. When several stored rows could be named (`entity_id` of `version` or `facts`), the
one with the lowest id is named. 'Lowest id' means the byte order of the id string: a server sorts
in byte order (Postgres `COLLATE "C"`, never a locale's collation). So a content holds its marker or
its facts, never both, and one version of each extractor (J-9). Accepted, it writes each upsert (one
identical to its stored row is not written again, so `extracted_at_ms` stays), deletes in the same
transaction the content's marker and the same extractor's older versions (J-9) and the named
deletes, and writes its receipt: no `files_events`, no `files_event_ops`, no head, no graph table.
A raw `files_facts` row write is refused from every caller. Labelling an entry deletes its
content's facts in the labelling transaction (120.2's writer).

**A listing.** `keeper-files` joins a folder's entries to the replica's `files_facts` rows of
`<domain>` by content id: `extracted` rows of a known extractor and version, each extractor's
highest version first. Each entry's facts are marked `outside_content` by its own path against the
drive's untrusted globs (`_drive.toml`'s `[integrity]` with `DEFAULT_UNTRUSTED`, read from the
device's cache), so one row is outside content under `00-inbox/` or `inbox/` and not under `10-notes/`. A
pattern is read as `keeper-ported`'s okf matcher reads it: only `*` and `?` are wildcards, `[`, `]`,
`{` and `}` are literal. While the drive has a live `_drive.toml` whose body the device does not hold
or cannot read or parse, every entry is `outside_content` (fail closed); with no `_drive.toml` the
defaults alone apply. `keeper-cli files ls --json` shows it as each entry's `facts`:
`{"outside_content", "sets": [{"extractor", "version", "values"}…]}`. This mark goes by the path alone: a
device's listing marks everything in `inbox/`, the person's own text too. `outside_content: false`
never makes a value safe to read as instructions: every value is the file's content, data, and a
model reading it enters it under `FILE_CONTENT_IS_DATA` whatever the mark says.

## Objects in parts

Files travel between a device and its database's object store over presigned URLs the server
grants, never through the replica SQLite or a sync round (story 115.3). A file's content id is
`sha256:<64 lowercase hex>` of the whole file; a part's digest is standard base64 (with padding)
of its raw SHA-256 (the `x-amz-checksum-sha256` form).

**Key spaces and metadata.** Each database `<db>` keeps its files under `files/<db>/`, separate
from Syncular's conversation blob space (`conv/<db>/blob/<partition>/sha256/<hex>`); the two never
overlap:

- content key of `sha256:<hex>`: `files/<db>/sha256/<hex>`
- staging prefix: `files/<db>/staging/`; a plan's staging key: `files/<db>/staging/<plan_id>`
- user metadata: one header `x-amz-meta-keeper-file`, whose value is unpadded base64url of the
  compact UTF-8 JSON `{"contentId":"sha256:<hex>","size":<n>,"mediaType":"<type>","uploadedAtMs":<ms>}`
  in that exact key order, with `mediaType` omitted when absent.

`object-layout.vectors.json` pins the prefixes, keys, refused ids, metadata encodings and
part-size rule (`limits.json`: `filePartThresholdBytes` for one `PUT`, `filePartBytes` per part
grown to `ceil(size / 10000)` rounded up to a MiB when a file would exceed 10,000 parts, with no
file size bound).

**Grant wire.** JSON over HTTP relative to the database mount `<server>/<db>` with
`Authorization: Bearer <token>`. A non-2xx answer carries `{"code","message"}` (`401`/`403` maps
to `sync.credential_refused`; `5xx` is retryable):

- `POST /files/upload-grant` `{contentId, size, mediaType?, partBytes, parts:[{number, sha256}]}`
  → `{present:true}` (and then the content stays for the sweep's grace) | `{url, expiresAtMs}` (single `PUT`) | `{planId, parts:[{number, url, expiresAtMs}]}`
- `POST /files/plans/<planId>/part-urls` `{numbers}` → `{parts:[{number, url, expiresAtMs}]}`
- `GET /files/plans/<planId>/parts` → `{parts:[{number, size}]}`
- `POST /files/plans/<planId>/complete` `{}` → `{status:"placed"|"verifying"}` (hash mismatch:
  `409` `files.hash_mismatch`)
- `POST /files/download-grant` `{contentId}` → `{url, expiresAtMs}`; an agent asks for a file by its entry and
  names its context, `{entry_id, content_id?, context_id}` → `{url, expiresAtMs, outside_content}`

`outside_content` (D-59) is a boolean: whether that entry is outside content for an agent (*Whose text in
`inbox` an agent may read*, *A file anywhere in a drive*). The entry decides and not the content id, which two
files may share; a retained version has its file's answer, and the bytes of a proposal are always `true`. For
a file in a zone only `false` clears a text: a reader takes for `true` an answer without the member, as an
older server gives it, an answer with any other value (`grants[]` in `outside-content.vectors.json`,
`keeper-files-api::outside::granted_outside`), and bytes it holds already and asked no grant for. In any
other folder `true` counts too, and a reader without an answer goes by the drive's globs, as before.

Two rules of this wire the client enforces:

- **`planId` grammar.** A `planId` matches `[A-Za-z0-9._-]{1,128}` and is neither `.` nor `..`
  (it names the staging key and goes into the paths above). The client refuses any other
  `planId` and fails the upload; a server must therefore mint its own id, never pass a store's
  multipart `UploadId` through.
- **A forgotten plan.** For a plan the server no longer holds (unknown, aborted by the staging
  sweep, or already completed), `GET …/parts`, `POST …/part-urls` and `POST …/complete` answer
  `404` `{"code":"files.plan_unknown"}`. On that answer to `GET …/parts` (which the client asks
  first when it resumes from a plan file) the client deletes its plan file and asks
  `upload-grant` again; from `part-urls` or `complete` it fails the attempt, and the next
  attempt does the same. Any other answer keeps the plan file, so every later upload of that file
  on that device fails until the plan file is removed by hand.

**Store wire and origin check.** The client sends no credential to the object store:

- single `PUT <url>` with `Content-Length: <size>` and `x-amz-checksum-sha256: <whole-file b64>` → `200`
- part `PUT <url>` with `Content-Length: <part len>` and `x-amz-checksum-sha256: <part b64>` → `200`
  (wrong length or bytes → `400`/`403`)
- `GET <url>` with optional `Range: bytes=<from>-` → `200` or `206` (`Content-Range: bytes <from>-<last>/<size>`);
  an expired URL answers `403`

A presigned URL is only ever contacted if its origin matches either the store origin the server
announced in `GET /databases`'s `store` field (`scheme://host[:port]`, with no path, query or
credential) or the server's own origin; any other origin is refused locally with
`transport.foreign_origin`.

**Plan file.** A multipart upload's plan stays on the device at `<plan_dir>/<hex>.plan.json`
(`{contentId, size, partBytes, planId, parts, fileLen, fileModifiedMs}`), never in the replica
SQLite. It is written after the upload grant, removed on completion, and discarded on resume if
the local file's length or modification time has changed.

## The live check

`bun run check:syncular:live` runs a server's startup — `PostgresServerStorage.migrate()` and
`ensureSyncServerReady` over `syncular.generated.ts` — against a real Postgres, twice, for every
URL in `KEEPER_SYNC_TEST_PG_URL` (space-separated). Each URL logs in as a role whose `search_path`
names its own schema, which must be empty: a schema that already holds anything is refused. It
fails unless the first start puts every contract table in that schema and none in `public`, the
second start changes no table, column, index or schema marker, and the rows this run commits
through the push path — in a fresh partition, under fresh ids and commit ids, so no write is a
cached replay of an earlier run — come back page by page from a registered `sessionPage`, which
refuses a page key the actor does not hold; and unless an agent instance's `agentMemoryOwn` and
`agentMemoryFamily` subscriptions receive its own rows and its family peers' rows, and never
another family's. Point it at a fresh, throwaway database.

Which tables a unit covers is the server's own answer (`coveredTables`), never the script's. The
graph line "none across units" has a self-test, `scripts/check-syncular-live.test.ts`: it declares
the four ledger tables under `kg_graph` as well, regenerates that contract beside a copy of the
script, and expects the check to fail on that line. It needs a fresh schema of its own in
`KEEPER_SYNC_TEST_PG_MUTANT_URL` and is skipped without one.

## Jobs

A job is a row in the domain it belongs to, with one claim the server fences (DF/AD-17; no
Temporal). Its three tables change only through the registered `jobs.*` commands; a raw row write
to `jobs`, `job_claims` or `job_capabilities` is refused, service writes included (122.2). `kind` is
a namespaced lowercase name (`<namespace>.<name>`, at most 64 bytes) the contract never
enumerates: kinds are closed in keeper-hq's registry (122.2), and no scope pattern names one
(DF/AD-4). `keeper-jobs-api` is keeper's copy of these types and checks.

**Tables** (`migrations/0012_jobs/up.sql`; no declared reference between `jobs` and `job_claims`,
which move together):

- `jobs`: `id` (ULID), `domain`, `page_key`, `kind`, `input`, `input_blob`, `input_digest`, `runs_on`
  (`server`, `any` or `node:<capability>`), `state` (`queued`, `claimed`, `succeeded`, `failed`,
  `cancelled`, `dead`), `attempt`, `max_attempts`, `not_before_ms`, `plan_blob`, `plan_attempt_id`,
  `note`, `result`, `result_blob`, `effects`, `error_code`, `error_sentence`, `submitter_actor`,
  `submitter_client`, `submitter_context`, `submitted_at_ms`, `updated_at_ms`, `ended_at_ms`,
  `cancel_requested_at_ms`, `revision`, `author_actor`, `author_client`.
- `job_claims`: `job_id` (key), `domain`, `page_key`, `holder_actor`, `holder_client`, `attempt_id`,
  `epoch`, `lease_ms`, `acquired_at_ms`, `renewed_at_ms`, `released`, `revision`, authorship.
- `job_capabilities`: `id` (the client scope, *Ids*), `domain`, `actor_id`, `client_id`,
  `capabilities` (ascending, distinct), `declared_at_ms`, `revision`, authorship.

**Scope and isolation.** While a job has not ended, its `jobs` and `job_claims` rows live under
`jobs_page` = `<domain>/open`. The command that ends it (`jobs.complete`, a `jobs.fail` leaving it
`failed`, `dead` or `cancelled`, `jobs.cancel`, `jobs.release`, or a `jobs.claim` ending it `dead`
or `cancelled`) moves both rows to `<domain>/<yyyy-mm>`, the UTC month it ended in, in the same
commit, by Syncular's explicit scope move: an upsert and a `rescope` of the
same row (0.97 `dist/push.js:215-275`, §2.2: only scope columns may differ; the delete under the
old scopes and the upsert under the new are emitted at the next version). A client subscribing the
current month and `<domain>/open` therefore holds every running job however old, and every job
that ended this month (`scripts/jobs-scope-move.test.ts` runs the move on the real server). The
scope promises **no per-kind isolation**: any reader of the domain, and any worker serving it,
reads every job of the months it subscribes, inputs, plans and results included. A ceiling of
kinds is enforced by the server on commands and byte grants, and by the trusted runtime on reads
(DF/AD-7). A person who does not read a domain receives nothing of its jobs. A terminal state
(`succeeded`, `failed`, `cancelled`, `dead`) never changes.

**Commands.** Every `jobs.*` command's `params` is KG1's envelope `{version: 1, request_id: <ULID>,
context_id: <ULID> | null, payload: {…}}` (*The knowledge graph*, Requests); its digest is the
SHA-256 of the JCS bytes of `{version, descriptor, context_id, payload}`. The receipt is
`{descriptor, request_id, request_digest, outcome: accepted | conflict | rejected, code?,
commit_seq?, attempt_id?, epoch?}`; the same request id with the same digest is answered from the
record, with another digest `idempotency_mismatch`. A judgement that ends a job while refusing the
command (a claim beyond the attempt bound or after a cancel request) is answered `rejected` with
its `code` and the `commit_seq` of the commit that ended the job.

| descriptor | payload | caller | effect |
| --- | --- | --- | --- |
| `jobs.submit` | `{job_id, kind, input?: {refs, params}, input_blob?, runs_on, max_attempts, not_before_ms?}` | person, agent or tool | a `queued` job under `<domain>/open`, with `input_digest`; `input` and `input_blob` exclusive |
| `jobs.cancel` | `{job_id, expected_revision}` | the submitter | a `queued` job ends `cancelled` at once (claim released, both rows moved); a `claimed` job records `cancel_requested_at_ms`, which its current attempt meets at its next `jobs.renew` (refused `cancel_requested`); its `jobs.complete` or `jobs.fail` is still recorded; a stale `expected_revision` is `conflict` |
| `jobs.claim` | `{job_id, expected_claim_revision, lease_ms}` (`0` when no claim row) | a worker | acquires a due job; the receipt carries the new `attempt_id`, `epoch` and `commit_seq`; stale revision `conflict`; a job with a cancel request ends `cancelled` (receipt `cancel_requested`) and one with no attempt left ends `dead` (receipt `attempts_exhausted`), both moving the rows |
| `jobs.renew` | `{job_id, attempt_id}` | the holder | `renewed_at_ms` = the server's clock; refused `cancel_requested` once a cancel is requested |
| `jobs.release` | `{job_id, attempt_id}` | the holder | the claim `released`; the job `queued`, or `dead` at its last attempt, or `cancelled` when a cancel was requested |
| `jobs.progress` | `{job_id, attempt_id, note?, plan_blob?, input_digest}` | the holder | a note and, once, the plan bound to `input_digest`: a second plan `plan_exists`, another digest `input_moved` |
| `jobs.complete` | `{job_id, attempt_id, result? \| result_blob?, effects}` | the holder | ends the job `succeeded`, releases the claim, moves both rows |
| `jobs.fail` | `{job_id, attempt_id, error_code, sentence, retryable, effects?}` | the holder | retryable with attempts left: `queued` (a cancel request turns a re-queue into `cancelled`); otherwise ends `failed` (not retryable) or `dead`, and moves both rows |
| `jobs.declare_capability` | `{capabilities}` | any client | replaces the caller's own `job_capabilities` row (122.5 builds on it) |

**A connection's run** is a job of kind `connection.sync` placed on `node:connection`, 3 attempts at
most, its lease 360,000 ms. `params` is `{connection, runner, reason: schedule | asked}` and at most one
of `full` and `resolve`. A connection other than a `manual` one is due when its `every` has passed since
its last run ended, however it ended, or at once when it never ran, and while no run of it is open; an
`asked` run is due at once. It is late when it has been due for longer than `every`. A run that names a
machine the document no longer names is nobody's to take and counts as open only while that machine
holds it. The run's effects are its files' and nodes' own changes, so it reports none
(`connections.vectors.json`, `schedule`).

**References** (never inline bytes): `{type: row, table, id}`, `{type: job_blob, job_id, column:
input_blob | plan_blob | result_blob}`, `{type: file, entry_id, content_id}` (plain ids, never a
`blob_ref`; 116.1), `{type: graph_node, id, revision}`, `{type: graph_event, id}`, `{type: proposal,
id}`. `input_blob`, `plan_blob` and `result_blob` are `BLOB_REF` columns of the conversation key
space (DF/AD-8's third class), never the files one.

**Effect identity** `(job_id, ordinal)`, carried in the effect where the domain replicates it: a
graph change writes `<job_id>/<ordinal>` as a property (122.3's fixture `test:effect`, a later
model kind the profile's reserved `okf:plan`); a proposal uses the id the plan fixed in advance; a
file change carries `job_effect` `{job_id, ordinal, attempt_id}` in the files envelope's `job`
field (116.1 decision 13). Through `job_id` every effect names its job, and the job its submitter.

**Attempts, epoch and lapse.** `epoch` counts acquisitions and rises on every one: a first claim,
a takeover, a re-claim after release, a restart with the same client, A→B→A. The session claim's
rule (a rise only on a new holder client) is not reused: a same-client restart would keep its
epoch and a stale attempt would pass. **Expiry (Ambiguity 1, settled):** the judge is the server's
own clock against the `renewed_at_ms` it recorded on accepting the attempt's last `jobs.claim` or
`jobs.renew` (lapsed when `now_ms >= renewed_at_ms + lease_ms`), as the turn ledger keeps its own
record; never one host's wall clock against another's, because hosts' clocks differ and one
worker's monotonic clock means nothing to another. A lapsed claim only permits a takeover; until
one, the attempt stays current. The fence is the server-minted `attempt_id`: once another
acquisition mints a new one, the old attempt's writes are refused `stale_attempt`.

**Bounds and codes.** A command is checked in a fixed order: its encoded size (`jobRowMaxBytes`),
the envelope (`unsupported_version` before anything else in it), the payload's shape, then each
bound of `limits.json`. The stable codes: `invalid_request`, `unsupported_version`,
`idempotency_mismatch`, `row_too_large`, `inline_too_large`, `note_too_large`, `too_many_refs`,
`too_many_effects`, `plan_too_large`, `lease_out_of_range`, `attempts_out_of_range`,
`too_many_open`, `job_exists`, `unknown_job`, `terminal`, `conflict`, `not_due`,
`attempts_exhausted`, `stale_attempt`, `plan_exists`, `input_moved`, `invalid_effect`,
`cancel_requested`.

## A2UI

A person's agent surfaces (A2UI/AD-2, AD-14; E04 story 1) live in each device's own store
(`<data dir>/a2ui/a2ui.db`); a device whose person chose a sync target on it
(`a2ui.sync_target`, a device-local setting no file and no agent sets) replicates them into that
one domain as rows of four tables. `keeper-a2ui` is keeper's writer and the one reader that
decodes their state; a server checks them without decoding it.

**Tables** (`migrations/0019_a2ui/up.sql`; no declared reference, since one commit's rows may
land before the definition they belong to):

- `a2ui_surfaces`: `id` (`<owner_actor>:<surface_id>`), `owner_actor`, `surface_id`, `epoch`,
  `definition_rev`, `title`, `definition` (JSON `{"catalog_id", "components"}`; null once the
  surface was dismissed or deleted, and then `title` is null too: a tombstone), `updated_at_ms`,
  authorship.
- `a2ui_snapshots`: `id` (`<owner_actor>:<surface_id>:<client>`, one per writing device),
  `owner_actor`, `surface_id`, `epoch`, `bytes`, `updated_at_ms`, authorship.
- `a2ui_deltas`: `id` (`<owner_actor>:<surface_id>:<epoch>:<sha256 hex of bytes>`), `owner_actor`,
  `surface_id`, `epoch`, `bytes`, `created_at_ms`, authorship. A writer deletes its own deltas once
  a snapshot of its own covers them.
- `a2ui_actions`: `id` (`<owner_actor>:<surface_id>:<action_id>`), `owner_actor`, `surface_id`,
  `epoch`, `action_id`, `source_component_id`, `event`, `context` (JSON), `at_ms`, authorship.
  Written only by a device whose `a2ui.sync_actions` is on; never read back by keeper, and to
  every other reader untrusted data, never a decision (A2UI/AD-11).

**Scope.** All four are under `a2ui_owner:{a2ui_owner}` on `owner_actor`. The server resolves
`a2ui_owner` to `[self]` for a person and to nothing for an agent instance or a tool; a device
subscribes with `a2uiOwn`. Rows are plaintext in the person's own domain (AD-421).

**Queries** (`queries/a2ui.syql`): `a2uiSurfaces(ownerActor)` reads a person's definitions by
`id`; `a2uiSnapshots`, `a2uiDeltas` (by `id`) and `a2uiActions` (by `at_ms, id`) read one
surface's rows, each `(ownerActor, surfaceId)`.

**State.** A surface's `/state` is one CRDT document per `epoch`. Every `bytes` starts with the
codec header line `{"codec":"loro","codec_version":1}\n` and is at most `a2uiBlobMaxBytes`; a
server checks the header and the size and never decodes the rest. A redraw, a dismissal or a
re-create starts a new document at a higher `epoch`, so rows of a lower `epoch` than a device's
own are ignored and two documents are never merged. A new `epoch` is a counter in the high bits
with 20 random low bits, so two devices that start a document of one surface from the same epoch
(both offline) still write two different epochs, and the higher one wins whole; an `epoch` or a
`definition_rev` past 2^52 - 1 is refused (so a surface keeps 2^32 documents of its own above any
it took); each surface counts its own epochs, so no row of one surface moves another's. No draft
(`/draft`) is ever a column, a key or a value of these tables (A2UI/AD-5).

**Definitions.** A definition draws only from `a2ui-catalog-v1.json` or
`a2ui-catalog-graph-v1.json` (its `catalog_id`) within `limits.json`'s `a2ui*` bounds, and a
receiving device validates it as its own store validates an upsert. A `keeper:graph/v1` definition
always records its `catalog_digest`. A definition may carry `slot`, the declared slot
(`<host module>/<place>/v<n>`) its surface asks for (RJ/AD-7), only when it has one: a receiving
device checks its grammar, never whether its own modules declare it. Devices
order a surface's definitions by `(epoch, definition_rev, sha256(definition ‖ 0x00 ‖ title))`,
compared in that order, with the definition's canonical JSON (keys sorted) and an absent
definition or title read as empty: the greater wins on every device. A deletion (an agent's, or a
person's dismissal) writes a tombstone over a new `epoch`, so it outlives anything any device wrote
of the old document offline; a device that deleted a surface keeps its tombstone's key, takes no
definition ordered at or below it, and writes the tombstone again over one the domain holds lower.
A device that only adopted a surface drops it under a tombstone, and at its person's own dismissal; the device
that created it keeps it dismissed (its owner token and action log) until it is evicted. A surface restored from
a saved state has no owner token, so its dismissal removes it at once, with a tombstone.

**What a writer guarantees.** keeper refuses, and never takes again until the row changes, a row
another actor wrote, an `a2ui_surfaces` row that breaks its id, tombstone or size rule, and a blob
whose hex passes `a2uiBlobMaxBytes`; E04 story 2's server may refuse any row that breaks one:

- Ids: `a2ui_surfaces.id` is exactly `<owner_actor>:<surface_id>`, `a2ui_snapshots.id`
  `<owner_actor>:<surface_id>:<author_client>`, `a2ui_deltas.id`
  `<owner_actor>:<surface_id>:<epoch>:<lowercase sha256 hex of bytes>`, `a2ui_actions.id`
  `<owner_actor>:<surface_id>:<action_id>`; `surface_id` matches `^[a-z][a-z0-9_]{2,55}$`.
- Authorship: `author_actor` = `owner_actor` = the writing identity's actor (a person writes only
  their own surfaces), and `author_client` = the writing device's client id.
- A tombstone has `definition` and `title` both null; a `definition` is at most
  `a2uiBatchMaxBytes` and a `title` at most `a2uiStringMaxBytes` bytes, checked before either is
  parsed; `epoch` and `definition_rev` are integers within 2^53-1, and a device takes none past
  2^52-1.

**Commits.** A device writes each surface's rows of one coalescing window
(`a2uiCoalesceWindowMs`) as one commit: its `a2ui_surfaces` row (when it changed) with the
snapshots, deltas and actions written with it. A server that refuses the surfaces row refuses that
whole commit, so it
refuses one only for a rule above (or the catalog's, the scope's, the header's or a size bound).
Ordering is the devices' (the key above): a device may write a surfaces row whose key is lower
than the one the server holds (it was offline), and the next pull settles it, so the server need
not, and should not, refuse a row for its key. If it does, it compares `(epoch, definition_rev)`
only, never the hash, and knows that the commit's state rows belong to that same older document,
which every device ignores once the greater one arrives.

**Saved states (D-125).** A person may keep a panel's state as one file of a drive, `*.panel.json`, and have it
drawn again. keeper makes the file's text (`a2ui.state_export`), and the files module writes it as any other
file; nothing about it is a row of these tables. It is one JSON object with these members and no other:

| member | what it is |
| --- | --- |
| `format` | `1` |
| `panel_id` | the panel's own id, 32 lowercase hex characters. It names a panel and not a surface: a copy restored from the file has it too, so more than one surface may. Each device gives its own to a surface that arrives there, and it is in no row of the tables above |
| `title` | the panel's title; absent when it has none |
| `tags` | optional, a list of at most `a2uiKeptFileMaxTags` strings: the tags the person gave this file. Absent when there are none |
| `saved_at_ms` | when it was saved |
| `catalog_id`, `catalog_digest` | the catalog it was drawn from. Without the digest it is the first of that catalog's history |
| `slot` | the slot it stood in; absent when it had none |
| `components`, `state` | its components and its whole `/state`, as `a2ui.state_snapshot` answers them |
| `origin` | optional, an object: who drew the panel, as it was told. Absent when nobody told. `told_by` is who told the conversation, `t3` (its environment named it to the program the agent called keeper with) or `agent`; `agent` is what the agent calls itself, always its own word; `t3_thread` names the conversation by its id in T3, never by its title, and `t3_environment` the T3 that holds it |
| `typed` | optional, an object keyed by `/draft/...` pointers (at most `a2uiTypedMaxBytes`, secret fields excluded): what the person had typed and not sent, written only when the person asks (`include_typed: true`) and restored back to the panel |
| `digest` | the SHA-256, lowercase hex, of the canonical JSON (keys sorted, no whitespace) of all other members |

- A file is at most `a2uiKeptFileMaxBytes`. keeper writes it in readable lines, or without them where those would
  pass the bound. It never holds an owner token, an action, a surface's id or its counters.
- A higher `format`, a member that is not in the table, and a catalog of keeper's own that the reader does not
  hold mean that a newer keeper wrote it: `a2ui_saved_newer`. It is not drawn, and what can be read of it is shown.
- What does not parse, or lacks a member or has one of another shape (including `"tags": null` or a `/state`
  value that cannot round-trip unchanged, such as a `null` object member or an integer outside `i64`), is
  `a2ui_saved_damaged`; what is too large `a2ui_saved_bytes`. Everything else is held against the rules of a
  drawn definition and its `/state`, with their reasons: the definition within `a2uiBatchMaxBytes`, the state
  within `a2uiStateMaxBytes`, for patches may have made it larger than a batch.
- A `digest` that does not match, or none, says that somebody changed the file. That is a notice and no refusal. One that does match says nothing: it has no
  key, so it shows a mistake and not a forger, and the checks above are what keeps a file harmless.
- keeper writes of `origin` what those who read the file may know. `t3_thread` is there only on a drive nobody but the person reads, for the id of a delegated conversation holds words of its task; anywhere
  else `origin` is `told_by: agent` with the agent's name, or absent where there is no name. `t3_environment` is there only beside a `t3_thread` and where the agent said it, never what keeper itself knows.
  A reader takes both from any file as below.
- `origin` decides nothing: the panel is drawn whatever it says. It is the file's word and nobody else's, also where `told_by` is `t3`: whoever can write the file can
  write it, and the digest. So a reader shows it as what the saved state says, of a copy beside and of one put in the place of its own panel alike, never as what T3 or an
  agent says and without a conversation's title. It is read for what an
  agent could have said and no more: an unknown member is passed over, a name is one line without hidden and direction characters of at most `a2uiOriginNameMaxBytes`, an id
  is ASCII letters, digits and `-._~:%`, a letter or a digit first, of at most `a2uiOriginIdMaxBytes`, and what is left without a name and a conversation, or has another
  `told_by`, is not known. Only an `origin` that is no object is damage. It is in no row of the tables above.
- `typed`, when present, is validated against `/draft/...` pointers, `a2uiTypedMaxBytes`, `a2uiStringMaxBytes`, `a2uiJsonMaxDepth`, lossless values and secret-field stripping, and restored into the panel's local unsent typed text for the signed-in account alone (never replicated).
- **A file's tags are its top-level `tags` and nothing else.** That is where a server looks for `private`. A `tags` anywhere in
  `state` or `components` is an agent's text and means nothing. Each is a tag by the drives' one policy (`tags` in
  `knowledge-graph.vectors.json`), of at most two levels, and compared by its canonical text; keeper writes that
  text. What is no list of such tags, or too long a one, is `a2ui_saved_damaged`. Only the person gives tags (`a2ui.state_export`), they count into the digest, and neither a panel nor a
  kept state has any.
- One byte order mark before the text is passed over. Of two members of one name the last counts.

**Where they lie.** keeper saves to `files/panels/<folder>/<time>-<name>.panel.json`: a folder for each panel, `<time>` as
`2026-12-26-0415` by the clock of the device that saves, `<name>` as the person typed it with `-` for whatever is a space,
a slash or a bracket, 80 characters at most before the ending, and a number after a name that is taken. No file is written
over and none is changed. A folder is a panel's when its files hold that `panel_id`, whatever the folder is called. Beside
them keeper writes `<folder>.panel.md`, the panel's page, made of these files alone and written anew as they change; it
names any other node by its link and never by its title or path, and has the tag `private` as soon as one of its states has it. A client
saves only to a domain whose entry in `GET /databases` says `saved_panels_outside: true` in an answer of now (*Domains and
the map*).

**Restored here.** A saved state may take the place of its own panel. To every other device that is a newer document like
any other: a higher `epoch`, the next `definition_rev`, a whole snapshot, written by the restoring device; no tombstone
stands between, and deltas of the `epoch` before enter nothing. Where `a2ui.sync_actions` is on, and an agent on that device
holds the surface's token, its log gains an `a2ui_actions` row with `event` `surface_restored`, `source_component_id`
`$keeper_chrome` and an empty `context`, as `surface_dismissed` is written. A device that takes a newer document over a
live surface whose token it holds writes the same event into its own log, and no row.

**Kept states.** Before a panel goes, by a dismissal, a delete, a tombstone from another device or an eviction, or is replaced by a
newer document, keeper keeps its last state for a while in the device's own store (D-125). A tombstone takes the panel from
every device and not what each of them kept. Such a state is no row, no column and no value of these tables, and no server ever sees that there is one.

To an agent the text of such a file is outside content wherever it lies (*Whose text in `inbox` an agent may
read*). `a2ui-saved.vectors.json` pins all of this but the bounds of a drawing, which `a2ui.vectors.json` has.

## Scoped section vectors (experimental, version 1)

[Reference cases](context-derivation.vectors.json) exercise the Notes chunker on
exact UTF-8 text, with half-open byte ranges. Section ordinals start at 1. Hash
the UTF-8 of `embedding_text(title, section)` with SHA-256 (lowercase hex).
The file name is the title. Exclude metadata rows. The two test profiles use
different salts for the same symmetric document/query encoder. Split on Unicode
whitespace, count words in bucket `SHA256(profile || 0x00 || word)[0] % 16`,
then L2 normalize in f32. Each finite unit vector is 64 bytes, serialized as
padded standard base64. Its digest covers the raw bytes.

On one authorized, current UTF-8 file (at most 4096 bytes, 64 chunks),
`context.vector_source` takes version, execution_id and entry_id. It returns the
current file excerpt and citation plus the trusted partition and profile. Verify
both before sending any local digest. Then `context.vector_pull` takes version, execution_id, entry_id, profile and
`known` vector digests scoped to that access partition. It returns one row
with version, domain, partition, entry_id, revision, content_id, title, profile,
can_publish and ordered bindings. Each binding extends the reference case with
status, vector_digest and vector. Missing or quarantined items carry two nulls.
A ready item omits bytes (null) only for a known digest. The client verifies
the inputs independently against the cited bytes before installing a snapshot.

`context.vector_publish` takes version, execution_id, entry_id, profile, revision,
content_id, ordinal, byte_start, byte_end, input_digest and vector. A command
acknowledges processing. Pull again for the current result. Duplicate identical
publications converge within the same domain, principal, permission partition,
read epoch, profile and input. Conflicting bytes quarantine the key. The server
assigns producer roles and enforces a 30-second grace period on fallback
production. No public subscription or schema migration is required. These
profiles exercise transport and invalidation only.

## Rooms

A room (CV/AD-10, epic-rooms story 6.1) is a multi-person, multi-agent conversation inside one
domain, stored in Syncular rows (`rooms`, `room_members`, `room_messages`). Rooms never cross
domains (INV-1): every member, invitee, addressee, replied message and optional `entry_id` belongs
to the same database. Rooms are **not end-to-end encrypted** (AD-421) — rows are plaintext in the
domain's database and every UI showing a room states so plainly. Matrix stays for people outside a
domain and for bridges.

`rooms.vectors.json` pins every bound, addressing resolution case and server refusal code; the
server implements these checks in story 6.2 and keeper's client in stories 6.3, 6.4 and 6.7.

**Tables** (`migrations/0020_rooms_and_live_files/up.sql`; no SQL foreign keys across tables
because each table carries its own scope pattern, Syncular §6.11):

- **`rooms`** (scope `room:{room}` on `id`):
  - `id` — `<clientId>.<n>` (`n` a positive decimal integer `1, 2, …`, no leading zeros), minted
    offline by a person's device client from its `roomUnusedIdsWindow` (16) pre-granted ids.
  - `title` — non-empty (trimmed) UTF-8 string, at most `roomTitleMaxBytes` (200) bytes, no ASCII
    control characters (`\u0000`–`\u001f`, `\u007f`).
  - `entry_id` — nullable ULID naming a `lifecycle = 'live'`, `kind = 'file'` entry of
    `files_entries` in this database when the room stands beside a file (C6-REQ-02, C6-REQ-16).
    Immutable once created. Holds only the entry id, never file bytes or a path; file access is
    still governed by the files module.
  - `invite` — JSON array of distinct non-owner actor ids of this database's `actors` directory
    (people and/or agents, never tools). Total room members (owners plus invited) may not exceed
    `roomMaxMembers` (64).
  - `archived` — boolean (`false` at creation). While `true`, no new messages may be posted and no
    new members may be invited; existing members may still read history and leave, and an owner
    may remove members or unarchive.
  - `created_by_actor`, `created_by_client`, `created_at_ms` — creator and UTC ms timestamp
    (immutable).
  - `last_activity_ms` — monotonic UTC ms timestamp (`>= created_at_ms`). Set equal to
    `created_at_ms` (or the opening message's `created_at_ms` in the same commit) on insert;
    thereafter bumped only by the server's service client when a `room_messages` row lands, so
    concurrent chatters never contend on `rooms`.
  - `author_actor`, `author_client` — V1 authorship.
- **`room_members`** (scopes `room:{room}` on `room_id`, `room_member:{room_member}` on
  `actor_id`):
  - `id` — `<room_id>/<actor_id>` (neither id contains `/` or `:`).
  - `room_id`, `actor_id` — immutable.
  - `role` — `owner` | `person` | `agent` (immutable on row writes; `owner` and `person` require
    `actors.kind = 'person'`, `agent` requires `actors.kind = 'agent'`).
  - `added_by_actor` — owner who added the member (`actor_id` for the room's creator; immutable).
  - `added_at_ms` — UTC ms (for service-inserted rows, server-stamped strictly greater than any
    earlier membership of `(room_id, actor_id)` in this room so a stale command cannot hit a
    re-invited membership; immutable).
  - `read_until` — nullable integer UTC ms of the newest message this member has read.
  - `author_actor`, `author_client` — V1 authorship.
- **`room_messages`** (scope `room_page:{room_page}` on `page_key`):
  - `id` — ULID minted by the sender.
  - `room_id` — the room's `id`.
  - `page_key` — `<room_id>/<yyyy-mm>`, the UTC month of `created_at_ms`, within
    `[room.created_at_ms month, server current month]` (same windowing rule as *Page keys*).
  - `author_kind` — `person` | `agent`, checked against `actors.kind` of `author_actor`.
  - `to_actors` — JSON array of distinct addressed member actor ids (*Addressees* below).
  - `reply_to_id` — nullable ULID of an existing `room_messages.id` in the same `room_id` (also
    used by an agent bridge for idempotent once-only replies across retries/restarts, C6-REQ-12).
  - `body` — non-empty (at least one non-whitespace character) UTF-8 text, at most
    `roomMessageMaxBytes` (65,536) bytes.
  - `metadata` — nullable JSON object (e.g. anchored comment quotes or agent thread provenance),
    at most `roomMetadataMaxBytes` (8,192) canonical UTF-8 bytes and nesting depth at most
    `roomJsonMaxDepth` (16).
  - `created_at_ms` — UTC ms.
  - `author_actor`, `author_client` — V1 authorship.

**Subscriptions and queries.** Clients subscribe `roomMemberships` (`room_member:{actorId}`) to
discover their rooms, `room` (`room:{roomId}`) for each room's metadata and full member list, and
`roomPage` (`room_page:{pageKey}`) for active months of messages. `queries/rooms.syql` defines
`memberRooms(actorId)`, `fileRooms(actorId, entryId)`, `roomMembers(roomId)` and the remote-capable
`roomPage(pageKey, beforeMs, beforeId, pageSize)` (twin of `sessionPage`, capped at 10,000 rows,
scoped under `room_page`).

**Who may read, insert, update and delete each row:**

| table | read | insert | update | delete |
| --- | --- | --- | --- | --- |
| `rooms` | current members of the room (`room:{roomId}`) | a `person` of this database only (never an agent or tool), with `id = <clientId>.<n>`, `archived = false`, and the creator's own `owner` row in `room_members` in the **same commit**; if `entry_id` is set, the creator must hold `reader` or above in this domain and `entry_id` must name a live `file` entry of this database | an `owner` member may change `title`, `archived`, or add actors to `invite` (never removing a current member via raw update, never changing `entry_id`, `created_by_*`, `created_at_ms` or `last_activity_ms`); the service client updates `last_activity_ms` on new messages and strips removed/departed actors from `invite`; non-owner people and agents never update `rooms` | **refused for everyone** (`rooms.delete_refused`); archive the room instead |
| `room_members` | current members of the room (`room:{roomId}`) see all members; any actor sees its own rows (`room_member:{actorId}`) | a `person` inserts **only** its own `owner` row (`actor_id = commit.actor`, `role = 'owner'`, `added_by_actor = commit.actor`, `read_until = null`) in the same commit that inserts `rooms`; every other member row (`person` or `agent`) is inserted **only** by the service client in reaction to an owner's `rooms.invite` | the member themself (`actor_id = commit.actor`) may update **only** `read_until` (plus authorship); every other column is immutable; nobody updates another member's row | a non-owner member (`person` or `agent`) may leave by deleting **only** its own row (the server then strips it from `rooms.invite`); an `owner` deleting its own row is refused (`rooms.owner_cannot_leave`); removing another member happens **only** through `rooms.remove_member` |
| `room_messages` | current members of the room (`room_page:{roomId}/{yyyy-mm}`) | any current member (`owner`, `person`, or `agent`) in the commit's candidate state (including invited actors when created in the same commit as `rooms`), while `rooms.archived = false` | **refused for everyone** (`rooms.message_immutable`) | **refused for everyone** (`rooms.message_immutable`) |

**Inviting, leaving and removing a member.**

- **Invite:** An owner adds one or more distinct non-owner actor ids of this database (`person` or
  `agent`) to `rooms.invite` (at room creation or via a `rooms` update while unarchived). Because
  a client holds `room_member:[self]` only, Syncular's scope check prevents any client from writing
  another actor's `room_members` row directly; the server's reaction materialises each newly
  invited actor's `room_members` row as the service client with `role` matching `actors.kind` and a
  strictly monotonic server-stamped `added_at_ms`.
- **Leave:** A non-owner member deletes its own `room_members` row. The server strips that actor
  from `rooms.invite` and stops granting `room:{roomId}` and `room_page:{roomId}/*` to that actor
  immediately.
- **Remove (`rooms.remove_member`):** Only an owner removes another member (either a `person` or an
  `agent` — unlike 1:1 sessions, rooms may add and remove any number of agents), through the
  registered command `POST /<database>/operations` (`kind: "command"`, `operationId:
  "rooms.remove_member"`), `params: { roomId, actorId, expectedAddedAtMs }`, with `requestId`
  idempotency identical to *Commands*'s `remove_member`. Inside one transaction, the server verifies
  that the caller is an `owner` of `roomId`, `actorId` is not the caller, `actorId` is currently a
  member and not an `owner`, and `added_at_ms === expectedAddedAtMs`; it then removes `actorId`
  from `rooms.invite` and deletes their `room_members` row in one commit. On the next sync (and
  over realtime), Syncular revokes the removed member's `room` and `room_page` units and refuses
  any later push or pull for that room: **a removed member receives nothing new** (C6-REQ-05).
  Re-inviting them later requires the owner to add them to `rooms.invite` anew, producing a higher
  `added_at_ms`.

**What an addressee (`to_actors`) may be (CV/AD-10).**

- **Client resolution (shown before sending, pinned in `rooms.vectors.json`'s `addressing[]`):**
  1. For a `person` sender:
     - If the person explicitly `@`-mentions one or more other current members of the room,
       `to_actors` is those distinct mentioned member ids, sorted ascending by UTF-8 bytes.
     - Else if the message replies to another message (`reply_to_id`) whose author is another
       current member of the room, `to_actors` is `[replied_author]`.
     - Else if the speech "to the agent" one-turn switch is active and the room has exactly one
       agent member, `to_actors` is `[that_agent]` (and the switch resets after the turn).
     - Else if the room has **exactly one person and exactly one agent**, `to_actors` is
       `[that_agent]`.
     - Else `to_actors` is all **other current person members** of the room, sorted ascending
       (`[]` if the sender is the only person in the room — never silently waking an agent when
       multiple people or multiple agents are present).
  2. For an `agent` sender:
     - If replying to a current `person` member, `[that_person]`; otherwise all current `person`
       members sorted ascending (`[]` if none). An agent **never** puts an agent in `to_actors`.
- **Server validation (enforced on every `room_messages` insert):**
  1. `to_actors` is a JSON array of distinct non-empty strings, length at most `roomMaxMembers`
     (64); `[]` is valid.
  2. `author_actor` is never in `to_actors` (`rooms.self_addressed`).
  3. Every entry is a current member of the room in the commit's candidate state, or stands in the
     room's `rooms.invite` there (its `room_members` row is written a moment after;
     `rooms.addressee_not_member` otherwise). The author must still be a current member
     (`rooms.not_member` otherwise).
  4. When `author_kind = 'agent'`, **no** entry may be an agent (`actors.kind = 'agent'` or
     `room_members.role = 'agent'`; `rooms.agent_cannot_address_agent`).
  5. **Defense in depth for bridges (C6-REQ-10, C6-REQ-12):** an agent bridge delivers a message to
     its T3 thread only when `author_kind = 'person'` and its own actor id is in `to_actors`; an
     agent's message never starts an agent.

**Refusal codes (`rooms.*`, pinned in `rooms.vectors.json`):**

| code | when refused |
| --- | --- |
| `rooms.forged_author` | `author_actor`, `author_client`, `created_by_actor`, `created_by_client` or `author_kind` does not match the authenticated commit identity and directory kind |
| `rooms.invalid_id` | `rooms.id` is not `<clientId>.<n>` (`n >= 1`, no leading zeros) on insert, `room_members.id` ≠ `<room_id>/<actor_id>`, or `room_messages.id` is not a valid ULID |
| `rooms.agent_cannot_create` | an agent or tool attempts to insert a `rooms` row |
| `rooms.missing_owner_member` | a commit inserts `rooms` without the creator's `owner` row in `room_members` |
| `rooms.invalid_title` | `rooms.title` is empty/whitespace-only, exceeds `roomTitleMaxBytes` (200), or holds ASCII control characters |
| `rooms.invalid_entry` | `rooms.entry_id` is non-null and not a valid ULID of a live `file` entry in this database, or the creator lacks `reader` or above |
| `rooms.owner_only` | a non-owner attempts to update `rooms` |
| `rooms.field_immutable` | an update changes an immutable column on `rooms` (`entry_id`, `created_by_*`, `created_at_ms`, `last_activity_ms` by non-service) or `room_members` (anything other than `read_until`) |
| `rooms.delete_refused` | any client attempts to delete a `rooms` row |
| `rooms.archived` | a room is inserted with `archived = true`, or a new invite or message targets an archived room |
| `rooms.invalid_invite` | `rooms.invite` is not an array of distinct non-empty strings, names an owner, or exceeds `roomMaxMembers` (64) |
| `rooms.unknown_actor` | `rooms.invite` names an id not present as a `person` or `agent` in this database's `actors` directory (INV-1) |
| `rooms.remove_via_command` | a raw `rooms` update drops a current member from `rooms.invite` instead of calling `rooms.remove_member` |
| `rooms.member_write_refused` | a non-service client inserts another actor's `room_members` row, inserts its own outside room creation or with a non-`owner` role, or updates/deletes another actor's row |
| `rooms.owner_cannot_leave` | an `owner` attempts to delete their own `room_members` row |
| `rooms.remove_member.not_owner` | `rooms.remove_member` caller is not an `owner` of the room |
| `rooms.remove_member.self` | `rooms.remove_member` targets the caller themself |
| `rooms.remove_member.owner` | `rooms.remove_member` targets an `owner` of the room |
| `rooms.remove_member.not_member` | `rooms.remove_member` targets an actor who is not currently a member |
| `rooms.member_changed` | `rooms.remove_member`'s `expectedAddedAtMs` differs from the member's current `added_at_ms` |
| `rooms.not_member` | a non-member attempts to insert a `room_messages` row |
| `rooms.invalid_page_key` | `room_messages.page_key` is not `<room_id>/<yyyy-mm>` matching `created_at_ms`, or falls outside `[room creation month, current server month]` |
| `rooms.invalid_addressees` | `room_messages.to_actors` is not a JSON array of distinct non-empty strings within `roomMaxMembers` (64) |
| `rooms.self_addressed` | `room_messages.to_actors` contains `author_actor` |
| `rooms.addressee_not_member` | `room_messages.to_actors` names an actor who is not a current member of the room |
| `rooms.agent_cannot_address_agent` | an `agent`'s `room_messages` row names an `agent` in `to_actors` |
| `rooms.invalid_reply_target` | `room_messages.reply_to_id` is not a valid ULID of a `room_messages` row in the same room |
| `rooms.message_empty` | `room_messages.body` is empty or whitespace-only |
| `rooms.message_too_large` | `room_messages.body` exceeds `roomMessageMaxBytes` (65,536) UTF-8 bytes |
| `rooms.metadata_invalid` | `room_messages.metadata` is not a JSON object or exceeds `roomJsonMaxDepth` (16) |
| `rooms.metadata_too_large` | `room_messages.metadata` exceeds `roomMetadataMaxBytes` (8,192) canonical UTF-8 bytes |
| `rooms.message_immutable` | any client attempts to update or delete an existing `room_messages` row |

## Live files

A live file (CV/AD-12, epic-rooms story 6.1) lets several people edit one UTF-8 text file of a
domain at once in a server-merged Yjs CRDT column (`files_live.crdt`, `crdtType: "yjs-doc"`),
checkpointing back to the drive through `files.put` with the expected revision. HTML files are
edited live as source. Both `@syncular/typegen` 0.97.0 and the vendored `syncular-client` 0.97.0
natively support `crdt` columns, and `@syncular/crdt-yjs` 0.97.0 (Apache-2.0, depending on `yjs`
MIT) supplies the server's `yjs-doc` merger.

`files-live.vectors.json` pins every bound, lifecycle transition and refusal code; keeper-hq
implements the server merger and commands in story 6.5 and keeper's collaborative editor in
story 6.6.

**Table** (`migrations/0020_rooms_and_live_files/up.sql`, scope `files_live:{files_live}` on
`live_key` = `<domain>/<id>`):

- `id` — the `files_entries.id` ULID (one live row per open file).
- `domain` — this database's domain name (INV-1).
- `live_key` — `<domain>/<id>`, the `files_live` scope column.
- `drive_key` — `<domain>/<drive>` copied from `files_entries.drive_key` (indexed by
  `files_live_drive_key`).
- `base_revision` — the `files_entries.revision` decimal string that the live document was seeded
  from or last checkpointed/merged against.
- `base_content_id` — the `files_entries.content_id` (`sha256:<64 hex>`) at `base_revision`, used
  as the common ancestor when merging an outside change.
- `crdt` — `CRDT NOT NULL` (`crdtType: "yjs-doc"`): server-merged Yjs-v1 update bytes holding the
  file's text in shared `Y.Text("text")` (UTF-16 offsets).
- `opened_by_actor`, `opened_at_ms` — the person who opened the live row and when (UTC ms).
- `checkpoint_at_ms` — nullable UTC ms of the last successful `files.put` checkpoint.
- `updated_at_ms` — UTC ms updated by the service client on open, checkpoint and outside-change
  merge.
- `author_actor`, `author_client` — authorship of the service writes (see sparse-CRDT rule below).

**Scope, subscription and query.** `files_live` has its own scope variable `files_live`
(`filesLive` subscription `{ files_live: "{liveKey}" }`, query `filesLiveRow(liveKey)` in
`queries/files-live.syql`). `resolveScopes` grants `files_live` equal to the exact list of
`live_key` values currently present in `files_live` (bounded by `filesLiveMaxOpenPerDomain` = 64,
never `'*'`) to any **person** holding `reader`, `editor`, `reviewer` or `owner` in the domain,
and grants **no value** to agents, tools or non-readers. A device subscribes only the file(s) it
has open.

**Who may read, insert, update and delete `files_live`:**

| actor / role | read (`filesLive` & `files.live_status`) | insert | update | delete |
| --- | --- | --- | --- | --- |
| `person` with `editor`, `reviewer` or `owner` | yes (all open `files_live` rows of the domain) | **only** via `files.live_open` command (raw insert refused `files_live.open_via_command` so two openers never double-seed a Yjs doc) | **CRDT-only sparse push** (`{ id, crdt }`, no `baseVersion`) merged server-side by `yjs-doc`; any non-`crdt` column change is refused `files_live.metadata_immutable` | **only** via `files.live_close` command (raw delete refused `files_live.close_via_command`) |
| `person` with `reader` | yes (read-only live view and presence) | refused (`files_live.not_editor`) | refused (`files_live.not_editor`) | refused (`files_live.not_editor`) |
| `person` whose role was downgraded or revoked | loses `files_live` scope on next sync (unit revoked) | refused (`files_live.not_editor`) | refused (`files_live.not_editor` / `sync.forbidden`, C6-REQ-13) | refused (`files_live.not_editor`) |
| `agent` or `tool` | **never** (`resolveScopes` grants `[]`; commands refused `files_live.agent_refused`) | refused (`files_live.agent_refused`) | refused (`files_live.agent_refused` / `sync.forbidden`) | refused (`files_live.agent_refused`) |
| service client (inside `files.live_*` / outside-change merge) | yes | yes (`files.live_open`) | yes (`base_revision`, `base_content_id`, `crdt`, `checkpoint_at_ms`, `updated_at_ms`, authorship) | yes (`files.live_close` / idle reaper after final checkpoint) |

*V1 sparse-CRDT note:* `syncular-client`'s `crdt_*` methods (and `@syncular/crdt-yjs` sparse pushes)
send only `{ id, crdt }` with no `baseVersion`, leaving every other column — including
`author_actor`, `author_client` and `updated_at_ms` — untouched so concurrent editors never
conflict on non-CRDT columns. For `files_live`, a client's sparse CRDT update therefore leaves
`author_actor` and `author_client` equal to `stored` (the service client); the server authenticates
and authorizes the push from the commit's authenticated `actorId` and `clientId`.

**Lifecycle — how a live row begins, edits, checkpoints and ends:**

All `files.live_*` commands use the KG1/jobs envelope `{ version: 1, request_id: <ULID>,
context_id: null, payload: {…} }` on `POST /<database>/operations` (`kind: "command"`), with
`request_id` bound to the SHA-256 digest of canonical `{ version, descriptor, context_id, payload }`
(`files_live.idempotency_mismatch` on digest reuse mismatch; `files_live.unsupported_version` for
`version ≠ 1`).

1. **Begin (`files.live_open { entry_id }`):**
   - Caller must be a `person` holding `editor`, `reviewer` or `owner` (`files_live.agent_refused`
     / `files_live.not_editor`).
   - `entry_id` must name a `lifecycle = 'live'`, `kind = 'file'` entry of `files_entries` in this
     database (`files_live.entry_not_found` / `files_live.not_a_file`) whose bytes are valid UTF-8
     text (`files_live.not_text`; HTML is admitted and edited as source) and whose size is at most
     `filesLiveMaxBytes` (524,288 bytes = 512 KiB; `files_live.too_large`).
   - If a `files_live` row already exists for `entry_id`, the command is **idempotent** and returns
     the existing row's `{ id, live_key, base_revision, opened_at_ms }` without re-seeding.
   - Otherwise, checks open live rows in the domain `< filesLiveMaxOpenPerDomain` (64;
     `files_live.too_many_open`), constructs one `Y.Doc`, inserts the UTF-8 text at index 0 of
     `Y.Text("text")`, checks the encoded Yjs state is at most `filesLiveCrdtMaxBytes`, and inserts the
     `files_live` row as the service client in one transaction.
   - Read-only check: `files.live_status` (registered query, `{ version: 1, entry_id }`, granted to
     any person at `reader` or above, refused to agents) returns `[{ live, live_key, base_revision,
     updated_at_ms }]` so readers know whether to subscribe `filesLive`.
2. **Edit, merge and cursors:**
   - Editors push CRDT-only sparse updates (`{ id, crdt }`, no `baseVersion`). The server merges
     `stored.crdt` and `incoming.crdt` via `@syncular/crdt-yjs`'s `yjs-doc` merger (malformed Yjs
     bytes fail `sync.crdt_merge_failed` / `files_live.invalid_crdt`) and enforces
     `filesLiveCrdtMaxBytes` (4 MiB) on the incoming update and the merged `crdt` bytes, and
     `filesLiveMaxBytes` (512 KiB) on the materialized UTF-8 text (`files_live.too_large`). The two
     bounds differ because a Yjs document keeps a trace of all it ever held: one bound for both would
     refuse a person's next letter in a file whose text is far below it. Closing and opening the file
     again starts from the text alone.
   - Ephemeral cursors travel as Syncular presence on `files_live:{live_key}` within
     `filesLivePresenceMaxBytes` (8,192 bytes per connection): `{ actor_id, client_id,
     display_name, anchor, head, updated_at_ms }` using UTF-16 code-unit offsets (or `null` when
     unfocused).
   - If an editor reconnects after a disconnect and the row was closed while offline, Syncular
     answers `sync.row_missing` on the sparse push; the client recovers by calling `files.live_open`
     and applying its local diff onto the reopened document so no letter is lost (C6-REQ-14).
3. **Checkpoint (`files.live_checkpoint { entry_id }` and periodic auto-checkpoint):**
   - Triggered by an editor/reviewer/owner (`files.live_checkpoint`), periodically by the server
     every `filesLiveCheckpointIntervalMs` (30,000 ms) while dirty, and before `files.live_close`.
   - Materializes `Y.Text("text")` as UTF-8 bytes. If its SHA-256 equals `base_content_id` and
     `files_entries.revision == base_revision`, the checkpoint is a clean no-op.
   - Otherwise uploads the materialized bytes to the domain's file object store and commits a
     `files.put` (`replace` on `entry_id` with `expected_revision = base_revision`), then updates
     `files_live.base_revision`, `base_content_id`, `checkpoint_at_ms` and `updated_at_ms` while
     keeping `crdt` intact so in-flight concurrent edits keep merging cleanly.
   - **Outside-change merge (C6-REQ-15):** If `files_entries.revision` moved from outside (e.g. a
     connection sync, CLI write or approved proposal), the server **never creates a conflict copy
     while the file is live**. Instead (both proactively when an outside `files.put` lands on an
     open entry and on `files.put` revision conflict during checkpoint), it reads the common
     ancestor bytes at `base_content_id` and the new outside bytes at `files_entries.content_id`
     (refusing with `files_live.entry_deleted`, `files_live.not_text` or `files_live.too_large` if
     deleted, non-UTF-8 or past 512 KiB), computes the minimal text diff from ancestor to outside,
     applies those edits as a Yjs update into `files_live.crdt`, advances `base_revision` and
     `base_content_id`, verifies that the merged `crdt` fits `filesLiveCrdtMaxBytes` and the text
     `filesLiveMaxBytes`, and
     completes `files.put` with the new `expected_revision`.
4. **End (`files.live_close { entry_id, expected_row_version? }` and idle reaper):**
   - Called by an editor/reviewer/owner when closing, or by the server's idle reaper after
     `filesLiveIdleTtlMs` (300,000 ms) with no active presence and no recent edits.
   - If the `files_live` row is already absent: idempotent success.
   - If `expected_row_version` is given and differs from the row's current Syncular
     `server_version`, refuses with `files_live.conflict` so a concurrent edit is not closed over.
   - Runs a final checkpoint through `files.put` first. If the final checkpoint fails (for instance
     `files_live.entry_deleted` or `files_live.too_large`), the `files_live` row is **kept** so no
     live text is lost (INV-3). Only once the checkpoint succeeds (or the row is already clean) does
     the server delete the `files_live` row as the service client.

**Refusal codes (`files_live.*`, pinned in `files-live.vectors.json`):**

| code | when refused |
| --- | --- |
| `files_live.agent_refused` | an agent or tool calls any `files.live_*` command/query or writes `files_live` |
| `files_live.not_editor` | a person without `editor`, `reviewer` or `owner` role (including `reader` or a lost role) attempts to open, edit, checkpoint or close `files_live` |
| `files_live.open_via_command` | a non-service client attempts a raw insert of `files_live` |
| `files_live.close_via_command` | a non-service client attempts a raw delete of `files_live` |
| `files_live.metadata_immutable` | a non-service client's `files_live` update modifies any column other than `crdt` |
| `files_live.invalid_crdt` | `crdt` is empty/null or not valid Yjs-v1 update bytes (Syncular's merger reports `sync.crdt_merge_failed` on push) |
| `files_live.too_large` | initial file bytes or materialized UTF-8 text exceed `filesLiveMaxBytes` (512 KiB), or an incoming `crdt` update or the merged `crdt` bytes exceed `filesLiveCrdtMaxBytes` (4 MiB) |
| `files_live.entry_not_found` | `entry_id` is not a valid ULID of a `lifecycle = 'live'` entry in `files_entries` of this database |
| `files_live.not_a_file` | `entry_id` names a `dir` entry rather than a `file` |
| `files_live.not_text` | the file's bytes are not valid UTF-8 text (or an outside change replaced it with non-UTF-8 bytes) |
| `files_live.too_many_open` | opening a new row would exceed `filesLiveMaxOpenPerDomain` (64) open live files in the domain |
| `files_live.not_open` | `files.live_checkpoint` names an `entry_id` with no open `files_live` row |
| `files_live.entry_deleted` | the underlying `files_entries` row is no longer `live` at checkpoint or close (live row is retained, INV-3) |
| `files_live.conflict` | `files.live_close`'s `expected_row_version` does not match the `files_live` row's current `server_version` |
| `files_live.invalid_request` | malformed envelope or params on a `files.live_*` command or query |
| `files_live.unsupported_version` | command or query envelope `version` ≠ 1 |
| `files_live.idempotency_mismatch` | a `files.live_*` command reuses a `request_id` with a different request digest |
