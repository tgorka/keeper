-- What a file says about itself, schema version 15 (the README's *The drive*, *What a file says
-- about itself*; story 122.6, decision 18's reservation). 0001-0014 are never re-opened: this
-- migration only adds, and no column of `files_entries` or any other manifest table changes.
--
-- One derived row per content and extractor version, in no ledger: never an event, never a head
-- move, never a graph change (G-26). Written only by the `files.record_facts` command of a
-- `files.extract` job's current attempt; a raw sync write is refused, the service's included.
-- `id` is `<content_id>/<extractor>/<extractor_version>`, so two paths holding one content share
-- one row. The row carries no trust mark (H-11): whether a value is outside content is the
-- listing entry's, decided at read by the drive's untrusted globs.
--
-- `facts_key` is the scope column (`files_facts`): `<domain>` for every row a reader may hold,
-- `<domain>/none` for a "nothing to extract" marker (extractor `sniff`), which only the
-- extraction kind's own tool holds and no device subscribes (M-12).
CREATE TABLE files_facts (
  id TEXT PRIMARY KEY,
  domain TEXT NOT NULL,
  facts_key TEXT NOT NULL,
  content_id TEXT NOT NULL,
  extractor TEXT NOT NULL,
  extractor_version INTEGER NOT NULL,
  media_type TEXT NOT NULL,
  -- `extracted` | `not_extracted`, written only by the command.
  status TEXT NOT NULL,
  -- null when `extracted`; `unsupported_type` | `byte_budget` | `time_budget` | `unreadable`.
  reason TEXT,
  -- The closed keys of `syncular/files-facts.json` for this extractor and version, at most 4 KiB
  -- of canonical JSON; null unless `extracted`.
  facts JSON,
  bytes_read INTEGER NOT NULL,
  extracted_at_ms INTEGER NOT NULL,
  job_id TEXT NOT NULL
);

CREATE INDEX files_facts_content ON files_facts (content_id);
