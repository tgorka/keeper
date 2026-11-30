---
name: keeper
parent: EXPERIENCE.md
status: final
sources:
  - keeper-hq _bmad-output/planning-artifacts/data-foundation-2026-11-12/epic-118-your-drives-readable-without-git.md (FR-E118-4, "UX decisions owed")
  - keeper-hq _bmad-output/implementation-artifacts/118-4-git-stays-the-truth-while-you-look.md (118.4-AC3, AC5, AC6, AC8, AC9; T3)
  - docs/sync.md § 22
  - src-tauri/crates/keeper-files/src/readonly.rs (the sentences, the label, the verdict)
created: 2026-11-30
updated: 2026-11-30
---

# keeper — Experience extension: the read-only root of a git-synced drive (UX-DR-E118-1)

> Story 118.4. During a drive's shadow period (its domain announces `files_writes: shadow`) the same drive is
> reachable twice: the git-synced folder keeper already syncs, and the copy keeper-hq keeps in the domain's manifest.
> This record decides how the second one looks and speaks. Everything not restated here behaves as `EXPERIENCE.md`
> and the Files pane already do. Every sentence below is decided in Rust (`keeper-files::readonly`) and rendered
> verbatim, except the "as of" line, whose time the webview formats in the person's locale.

## The two names

| Where | Name shown | Source |
|---|---|---|
| Git-synced folder (unchanged) | the sync profile's name, e.g. `tgdrive`, in the folder tree | the profile |
| Read-only root | `<drive> · read-only copy`, e.g. `tgdrive · read-only copy` | `readonly::root_label` |

- **The label is what tells them apart.** The drive's own name comes first so the two read as the same drive;
  ` · read-only copy` says which one this is and that it is not the place to work. No domain name, no "manifest",
  "shadow", "fence" or "HQ" reaches the person: those are the system's words.
- **The badge**: a lock glyph (decorative, `aria-hidden`) and the word `Read-only`, quiet text beside the label. It is
  the glanceable mark when the label is truncated; it repeats the label's meaning on purpose and adds no third state.

## How current it is

- **"As of" line**: `As of the git commit of <date, time>` — the time of the git commit the copy holds
  (`files.freshness` → `last_commit_time_ms`), in the person's locale, medium date and short time. It is a commit's
  time, not the time of the last run: when git is quiet the copy is current and the time does not move, and the line
  must not read as a copy that stopped. (The owner's walk-through "the next morning the time has moved on" holds only
  when something was committed in between.) No line when the record holds no commit.
- **State sentences** (one at most, under the "as of" line, `role="status"`):

| State (`FreshnessState`) | When | Sentence |
|---|---|---|
| `current` / `updating` | last run ok, or running, within two cadence periods | none — the "as of" line alone |
| `stale` | no successful run for more than two periods (48 h) | "This copy may be out of date: it has not been updated from git for more than two days." |
| `failed` | the last run failed (e.g. "store unavailable") | "The last update from git failed; this copy shows the drive as of its last good update." |
| `never` | no run recorded | "This copy has not been updated from git yet." |

- The failed sentence names no cause: the cause ("store unavailable") is the operator's, in the record and in Kuma.
  "As of its last good update" points at the "as of" line above it, which still names the commit that update brought.
  A shadow domain exists only after its first import, so `failed` without an "as of" line does not arise in practice.
- Stale and failed are not alarms the person must act on: muted text, no red, no toast. Nothing the person can do
  here fixes them.

## What the person can and cannot do

- **Can**: list the root and its folders, go up a folder, open a photo, a video (seekable), audio and a PDF in keeper's
  viewers; the file is first brought into the device cache ("Bringing the file to this device…") and a fetch cut
  mid-way resumes from the bytes on disk.
- **Cannot**: rename, move, delete, create, upload or edit. No such control is rendered — absent, not disabled, as
  Files does for every surface a person may not change. The summary always carries the reason, and a viewer that
  would offer editing shows the same sentence as its refusal:
  "This drive is a read-only copy of its git repository. Change it in the git-synced folder; the copy follows on its
  next update." It tells the person where to go instead, not only that they may not.

## Layout

- **Desktop (Files pane)**: one section per read-only root under the folder tree, never inside it: summary (label +
  badge, "as of", state sentence, reason), then the listing (44 px rows: icon, name). Inside a folder an "Up one folder"
  control heads the listing. An opened file replaces the listing in the same section with a "Close file" control above
  the viewer. The viewer opens in the pane's column rather than the panel strip: the panel strip addresses files by
  sync profile, which a manifest entry does not have; widening it is not this story's.
- **Phone (Files level list)**: each root is one row after the sync folders, separated by a rule, with the lock glyph,
  the label and a chevron. The row opens the root as its own level: the header's title is the label and its back
  control returns to the folder list. The summary under the header does **not** repeat the label (the title names it);
  it starts with the badge. Listing, "Up one folder", opening and closing are as on the desktop.

## Empty and offline

- **No fenced domain on this device** (no domain announces `shadow`, or the person is in none): no section, no row,
  no placeholder — nothing names a drive or domain the person is not in (118.4-AC9).
- **Empty folder / empty drive**: "This folder is empty." in the listing's place; the summary stays.
- **Offline**: the listing and the freshness come from the device's replica and still show; opening a file not yet in
  the cache fails with the shared sync sentence in a `role="alert"` line above the listing, and the listing stays.
  A root whose freshness cannot be read from the replica at all is left out (and logged) rather than shown without
  its "as of".

## Accessibility

- Each root is a `section` named by its label (a region landmark), so a screen reader lists "tgdrive · read-only copy"
  beside the folder tree.
- The state sentence is `role="status"` (polite: information, not an error the person caused). A failed listing or
  fetch is `role="alert"`.
- Every interactive target is at least **44 × 44 px** on touch: rows, the phone's root row, "Up one folder" and
  "Close file".
- **Focus never falls to the document.** The control pressed unmounts on each step, so focus moves on: into a folder →
  "Up one folder"; up → the row of the folder just left; a file opened → "Close file"; closed → the file's row.
- Glyphs are `aria-hidden`; every control has a visible text name; nothing relies on colour alone.

## Compared with keeper PR #676 (head `7efbe623`, mock shell, agent desktop, 2026-11-30)

| Decision | #676 | This record |
|---|---|---|
| Label, badge, reason, stale/failed/never sentences | as recorded | kept (Rust unchanged) |
| "As of" wording | `As of <time>` | `As of the git commit of <time>` (changed on `df/118-4-ux`) |
| Phone summary repeats the label under the title | yes | not repeated (changed on `df/118-4-ux`) |
| "Up one folder" / "Close file" ≥ 44 px | 32 px (`size="sm"`) | **open** — not changed on `df/118-4-ux` (copy-only rung, coordinator) |
| Focus after folder / open / close | falls to `BODY` | **open** — not changed on `df/118-4-ux` (copy-only rung, coordinator) |
