-- schema 17 (story 120.2): an agent's own drive write.

-- What kind of approval a row is: absent for an ordinary per-call approval, `release` for a release
-- of one file write (D-34). Written once, at insert, as `binding_digest` is.

ALTER TABLE approvals ADD COLUMN kind TEXT;

-- The domains whose content a release lets leave (a JSON array of domain names, ascending and
-- distinct); present exactly when `kind` is `release`, written once at insert.

ALTER TABLE approvals ADD COLUMN release_sources JSON;

-- What became of an approved `drive_write` call, copied by the server from the target domain's use
-- record: `{"outcome": "accepted", "domain", "event_id", "release_id"}` (state `consumed`) or
-- `{"outcome": "refused", "domain", "reason"}` (state `refused`). Absent while the outcome is not
-- known; written only by the server's own client.

ALTER TABLE approvals ADD COLUMN outcome JSON;
