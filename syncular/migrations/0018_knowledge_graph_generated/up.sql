-- schema 18 (story 117.3): the marker of a content a model wrote.

-- Set by the server to `okf.describe` on the content a reviewer's approval of an okf-describe
-- proposal creates or updates as the node's summary, and at no other time. Nothing clears it;
-- no client writes it; null on every other content.

ALTER TABLE kg_contents ADD COLUMN generated_by TEXT;
