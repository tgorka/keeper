# `_bmad-output/`

## BMAD v7 (from 2026-12-17)

The repository moved from BMAD v6.12 to v7. Everything in this directory is the **v6 record**:
planning moved to the keeper-hq BMAD workspace on 2026-11-12, so what is here is closed or stale.
It stays where it is, frozen and read-only, so no path that cites it breaks. It is not migrated
to v7's ticket tree.

- **New planning for keeper lives in the keeper-hq workspace**, not here: keeper is a member of
  that polyrepo workspace, and a checkout points at it with `git config bmad.workspace <path>`
  (local git config, never committed), so BMAD writes new planning to the workspace's
  `_bmad-output/`.
- The skills are committed in `.agents/skills/` (`.claude/skills/` links to them), pinned by
  `skills-lock.json`. Update them with `npx bmad-method update`, never by hand.
- Config is `_bmad/config.toml` with the committed team layer `_bmad/custom/` on top.
- New work is planned the v7 way: a `program-*`, `initiative-*` or `epic-*` folder with its
  tickets in `tickets/tickets.toml` (`bmad-agent-po`), built with `bmad-build`. There is no
  `sprint-status.yaml` in v7; the v6 ledger in `implementation-artifacts/` is history.
