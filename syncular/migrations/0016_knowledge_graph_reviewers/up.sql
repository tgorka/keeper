-- The knowledge graph's reviewer inbox, schema version 16 (the README's *The knowledge graph*,
-- *Proposals and decisions*; coordinator gate `kg1-side:reviewer-proposal-list`, RG C-03, before
-- story 117.4). 0001-0015 are never re-opened: this migration only adds, and no column of
-- `kg_proposals` changes.
--
-- One row per enumerated reviewer of one `kg_proposals` revision, `id`
-- `<proposal_id>/<revision>/<reviewer_actor>`: written by the server in the transaction that writes
-- the revision (one row per member of its `reviewers`, no more), and moved to the revision's
-- `status` in the transaction of every transition of that revision (supersession, approval,
-- rejection, expiry found at decide time), so a row's `status` always equals its revision's. Ids,
-- status and counts only, never the change or the source labels. Scoped by `kg_reviewer`, the
-- reviewer's actor id; the authoritative list is the read `graph.proposals`, which re-checks the
-- reviewer role, the expiry and the source labels per call. An expired revision's rows stay `open`
-- until a decision finds it expired: the read hides them by `expires_at_ms`.
CREATE TABLE kg_proposal_reviewers (
  id TEXT PRIMARY KEY,
  graph TEXT NOT NULL,
  reviewer_actor TEXT NOT NULL,
  proposal_id TEXT NOT NULL,
  revision TEXT NOT NULL,
  status TEXT NOT NULL,
  proposer_actor TEXT NOT NULL,
  expires_at_ms INTEGER,
  created_at_ms INTEGER NOT NULL,
  op_count INTEGER NOT NULL,
  author_actor TEXT NOT NULL,
  author_client TEXT NOT NULL
);

-- A transition moves every row of one revision.
CREATE INDEX kg_proposal_reviewers_revision ON kg_proposal_reviewers (proposal_id, revision);

-- `graph.proposals`: one reviewer's open rows in revision-id order (`<proposal_id>/<revision>`
-- byte order is `(proposal_id, revision)` order: a proposal id is a fixed-length ULID).
CREATE INDEX kg_proposal_reviewers_open ON kg_proposal_reviewers
  (reviewer_actor, status, proposal_id, revision);
