# Project decisions (`D-104` onward)

`../decisions.md` is a **frozen historical archive** covering `D-1` through `D-103`. Never append
new `## D-` sections to `docs/decisions.md`.

Every project decision from `D-104` onward lives in its own file in this directory so parallel
branches never collide on one append-only file.

## Filename grammar

```text
docs/decisions/D-NNN-<slug>.md
```

- Matches `^D-([0-9]{3,4})-([a-z0-9]+(?:-[a-z0-9]+)*)\.md$`.
- Numeric ID is `>= 104` with no extra leading zeros (3 digits for `D-104`..`D-999`, 4 digits from
  `D-1000` onward).
- `<slug>` is lowercase ASCII kebab-case (`a-z`, `0-9`, single `-` separators).

## Frontmatter template

Every decision file starts with YAML frontmatter:

```yaml
---
id: D-104
title: "Short imperative or declarative decision sentence"
date: "2026-12-25"
status: decided # decided | deferred | superseded | amended
story: "epic-name S1" # public story or PR citation only
amends: [] # optional list of existing D-N IDs this decision amends or supersedes
---
```

- `id` (required): must match the filename number (for example `D-104` in `D-104-<slug>.md`).
- `title` (required): non-empty decision title.
- `date` (required): ISO date `YYYY-MM-DD`.
- `status` (required): one of `decided`, `deferred`, `superseded`, or `amended`.
- `story` (required): public story, epic, or PR citation.
- `amends` (optional): YAML list of existing `D-<n>` IDs (archived in `../decisions.md` or sharded
  in this directory). To amend an archived decision, leave `../decisions.md` untouched and list it
  here (for example `amends: ["D-42"]`).

## Verification and ID collisions

Run `bun run check:decisions` (or `python3 scripts/check-decisions.py && python3 scripts/check-decisions-test.py`).

If two parallel branches happen to claim the same `D-<n>`, git merges the two distinct files
without text conflicts and `bun run check:decisions` reports both filenames along with
`next free: D-<max+1>`. Resolve by renaming the later file with `git mv` and bumping its `id:`
field.
