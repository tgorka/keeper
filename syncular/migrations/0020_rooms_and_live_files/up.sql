-- Rooms and live files, schema version 20 (the README's *Rooms* and *Live files*;
-- epic-rooms story 6.1, CV/AD-10, CV/AD-12, CV/AD-15). 0001-0019 are never
-- re-opened: this migration only adds.
--
-- Rooms: multi-person, multi-agent conversations inside one domain (`rooms`,
-- `room_members`, `room_messages`), plaintext (AD-421) and never crossing
-- domains (INV-1). A room may name a file entry (`entry_id`, no SQL foreign
-- key because `files_entries` lives under `files_drive`).
--
-- Live files: one row per currently open text file (`files_live`), carrying a
-- server-merged Yjs CRDT column (`crdt`, `yjs-doc`) under its own scope
-- `files_live:{files_live}` (`live_key` = `<domain>/<entry_id>`). Checkpoints
-- land through `files.put` with the expected revision.

-- One room of this database. `id` is `<clientId>.<n>` minted offline by a
-- person's device client; `entry_id` optionally names a live file entry of this
-- database; `invite` is a JSON array of distinct non-owner actor ids of this
-- database.
CREATE TABLE rooms (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  entry_id TEXT,
  invite JSON NOT NULL,
  archived BOOLEAN NOT NULL,
  created_by_actor TEXT NOT NULL,
  created_by_client TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL,
  last_activity_ms INTEGER NOT NULL,
  author_actor TEXT NOT NULL,
  author_client TEXT NOT NULL
);

CREATE INDEX rooms_entry_id ON rooms (entry_id);

-- Current membership of a room. `id` is `<room_id>/<actor_id>`. `role` is
-- `owner`, `person` or `agent`. No SQL reference to `rooms(id)` because this
-- table carries two scopes (`room` and `room_member`).
CREATE TABLE room_members (
  id TEXT PRIMARY KEY,
  room_id TEXT NOT NULL,
  actor_id TEXT NOT NULL,
  role TEXT NOT NULL,
  added_by_actor TEXT NOT NULL,
  added_at_ms INTEGER NOT NULL,
  read_until INTEGER,
  author_actor TEXT NOT NULL,
  author_client TEXT NOT NULL
);

CREATE INDEX room_members_room_id ON room_members (room_id);
CREATE INDEX room_members_actor_id ON room_members (actor_id);

-- One append-only message in a room, windowed by UTC month (`page_key` =
-- `<room_id>/<yyyy-mm>`). `id` is a ULID; `author_kind` is `person` or `agent`;
-- `to_actors` is a JSON array of distinct addressed member actor ids.
CREATE TABLE room_messages (
  id TEXT PRIMARY KEY,
  room_id TEXT NOT NULL,
  page_key TEXT NOT NULL,
  author_kind TEXT NOT NULL,
  to_actors JSON NOT NULL,
  reply_to_id TEXT,
  body TEXT NOT NULL,
  metadata JSON,
  created_at_ms INTEGER NOT NULL,
  author_actor TEXT NOT NULL,
  author_client TEXT NOT NULL
);

CREATE INDEX room_messages_page ON room_messages (page_key, created_at_ms, id);
CREATE INDEX room_messages_room_id ON room_messages (room_id);

-- One currently open live-edited text file of this database. `id` is the
-- `files_entries.id` ULID; `live_key` is `<domain>/<id>` (`files_live` scope);
-- `crdt` holds server-merged Yjs-v1 bytes (`yjs-doc`, `Y.Text("text")`), at
-- most `filesLiveCrdtMaxBytes`; its text is at most `filesLiveMaxBytes`.
CREATE TABLE files_live (
  id TEXT PRIMARY KEY,
  domain TEXT NOT NULL,
  live_key TEXT NOT NULL,
  drive_key TEXT NOT NULL,
  base_revision TEXT NOT NULL,
  base_content_id TEXT NOT NULL,
  crdt CRDT NOT NULL,
  opened_by_actor TEXT NOT NULL,
  opened_at_ms INTEGER NOT NULL,
  checkpoint_at_ms INTEGER,
  updated_at_ms INTEGER NOT NULL,
  author_actor TEXT NOT NULL,
  author_client TEXT NOT NULL
);

CREATE UNIQUE INDEX files_live_live_key ON files_live (live_key);
CREATE INDEX files_live_drive_key ON files_live (drive_key);
