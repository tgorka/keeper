-- A2UI surfaces as rows a person owns, schema version 19 (the README's *A2UI*; E04 story 1,
-- A2UI/AD-14). 0001-0018 are never re-opened: this migration only adds.
--
-- A device replicates the surfaces of its own `a2ui.db` into one domain the person chose on that
-- device (`a2ui.sync_target`): the definition as JSON, the state as opaque codec bytes (a snapshot
-- per device and the deltas after it), and, only behind the device flag `a2ui.sync_actions`, the
-- action log. Every row lives under `a2ui_owner:{a2ui_owner}` on `owner_actor`, granted to that
-- person alone. No column holds a draft (A2UI/AD-5): only `/state` bytes and definitions travel.
-- Every `bytes` starts with the codec header line (`{"codec":"loro","codec_version":1}\n`), so a
-- server checks which codec wrote it without decoding it. No reference is declared: the rows of
-- one commit may land before the definition they belong to.

-- One surface's definition. `id` is `<owner_actor>:<surface_id>`. `epoch` is the generation of the
-- surface's state document (a redraw, a dismissal or a re-create starts a new one, higher): a
-- counter in the high bits with 20 random low bits, so two writers' documents of one surface differ
-- even when both start from the same epoch, and never past 2^53 - 1; `definition_rev` counts
-- definition changes within it. `definition` is `{"catalog_id": …, "components": [...]}`, null
-- (with `title`) once the surface was dismissed or deleted. The definition order is
-- `(epoch, definition_rev, sha256(definition ‖ 0x00 ‖ title))`.
CREATE TABLE a2ui_surfaces (
  id TEXT PRIMARY KEY,
  owner_actor TEXT NOT NULL,
  surface_id TEXT NOT NULL,
  epoch INTEGER NOT NULL,
  definition_rev INTEGER NOT NULL,
  title TEXT,
  definition JSON,
  updated_at_ms INTEGER NOT NULL,
  author_actor TEXT NOT NULL,
  author_client TEXT NOT NULL
);

CREATE INDEX a2ui_surfaces_owner_surface ON a2ui_surfaces (owner_actor, surface_id);

-- One device's snapshot of a surface's state at `epoch`. `id` is
-- `<owner_actor>:<surface_id>:<client>`, the client that wrote it.
CREATE TABLE a2ui_snapshots (
  id TEXT PRIMARY KEY,
  owner_actor TEXT NOT NULL,
  surface_id TEXT NOT NULL,
  epoch INTEGER NOT NULL,
  bytes BLOB NOT NULL,
  updated_at_ms INTEGER NOT NULL,
  author_actor TEXT NOT NULL,
  author_client TEXT NOT NULL
);

CREATE INDEX a2ui_snapshots_owner_surface ON a2ui_snapshots (owner_actor, surface_id);

-- One delta of a surface's state at `epoch`, after its writer's snapshot. `id` is
-- `<owner_actor>:<surface_id>:<epoch>:<sha256 hex of bytes>`; its writer deletes it once a
-- snapshot of its own covers it.
CREATE TABLE a2ui_deltas (
  id TEXT PRIMARY KEY,
  owner_actor TEXT NOT NULL,
  surface_id TEXT NOT NULL,
  epoch INTEGER NOT NULL,
  bytes BLOB NOT NULL,
  created_at_ms INTEGER NOT NULL,
  author_actor TEXT NOT NULL,
  author_client TEXT NOT NULL
);

CREATE INDEX a2ui_deltas_owner_surface ON a2ui_deltas (owner_actor, surface_id);

-- One action a person took on a surface (a click's bound context, or keeper's own
-- `surface_dismissed`), written only by a device whose `a2ui.sync_actions` is on. `id` is
-- `<owner_actor>:<surface_id>:<action_id>`. Untrusted data for every reader: never a decision.
CREATE TABLE a2ui_actions (
  id TEXT PRIMARY KEY,
  owner_actor TEXT NOT NULL,
  surface_id TEXT NOT NULL,
  epoch INTEGER NOT NULL,
  action_id TEXT NOT NULL,
  source_component_id TEXT NOT NULL,
  event TEXT NOT NULL,
  context JSON NOT NULL,
  at_ms INTEGER NOT NULL,
  author_actor TEXT NOT NULL,
  author_client TEXT NOT NULL
);

CREATE INDEX a2ui_actions_owner_surface ON a2ui_actions (owner_actor, surface_id);
