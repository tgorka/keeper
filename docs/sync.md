# Folder Sync (Ended)

Git folder sync ended in this release (see `docs/decisions.md` D-46). The `keeper-sync` crate, the standalone Linux daemon `keeper-syncd`, Settings › Sync, the Tasks view, copy jobs, repository browsing/brokers, and phone git push have been removed.

## What an existing install sees and should do

- **One-time notice:** On first launch after upgrading, Settings shows a one-time notice listing the git drives keeper no longer syncs. Dismissing it acknowledges the retirement on that device (`drives.retired.ack`).
- **Your folders are untouched:** Nothing is deleted. Every former git drive stays on disk with its `.git` directory intact.
- **Continuing to sync a repository:** Use `git` directly or another sync tool.
- **Git-LFS filter:** If a former git drive's repository config names keeper as its git-lfs filter, keeper now refuses (exits with status 1) and git passes content through. Run `git lfs install` in that repository to restore standard git-lfs handling.

## Removing `keeper-syncd` on Linux

`keeper-syncd` binaries are no longer built or published. Stop and remove any installed units, binary, and config:

```sh
systemctl --user disable --now 'keeper-syncd*.service'
```

Then delete the `keeper-syncd` binary and `~/.config/keeper-sync/`.

## Where drives live now

Drives are now `keeper-files` drives — a person's domain drives synced through keeper-hq (Stories 119.x/120.x) — holding notes, recordings, transcription assets, sessions, and viewers.
