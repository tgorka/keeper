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

## After the computer stopped without warning

When a system stops without an orderly end (the power went, the battery was empty, it had to be switched off), its disk may
lack the last seconds of what was written: a file can be missing, empty, cut off, or the version before. keeper cannot tell
from the bytes whether that is so or whether somebody worked on the file. So at the next start it looks once at each file in
a drive's folder, before it does anything else with it. **Until that is done nothing of that drive leaves this device**, by
whatever way: what you save, move or delete meanwhile waits and goes after it. The drive's card says how many files are left,
and whether it waits for the disk with the folder or for the server. Other drives go on.

- **As keeper left it, or as the drive has it:** nothing happens, and nothing is said.
- **Missing or empty:** it is fetched from the drive again, and the drive's card says so. Until then its last version stays
  the base of whatever you write in its place. An empty file that a program may have open is to check instead.
- **Anything else** stays where it lies, is **not sent**, and is on the drive's card as "to check". You choose, for one file or
  for all: *Use the drive's version* (yours is kept beside it as a copy, unless the drive has it already) or *Send mine*.
- **A file keeper does not know** goes up as always, unless the drive has or had the same bytes, or it is a file keeper knew
  under another name: then keeper itself may have moved or removed it a moment before, and it is to check as well; so is an
  empty one. *Remove it here* takes it away. The server is asked which bytes it has.
- **A file that cannot be read** is not sent and holds up nothing else. keeper looks at it again when that changes.

A file written since the system started was not damaged by a stop before it: it is yours, and only waits. keeper believes this
of a clock that puts the start after everything it knows from before the stop, and of no time that has not come yet; else it
looks at such a file like at any other. A file that is to check stays so under another name: a name says nothing of what is in
it. After an orderly end, and when keeper alone was closed or ended, nothing of all this happens.

On purpose, some things take longer after such a stop:

- An edit, a deletion or a new name that had not reached the server before the stop does not go up by itself. The edit waits
  for your choice; what you had deleted comes back once, and goes when you delete it again. So does what you delete in the
  first moments of a start, before keeper has looked at it.
- Without a connection the look cannot end, and a drive whose disk is not here waits for the disk.
- A folder you had renamed without a connection comes back under its old name, and its files under the new one are to check.
- The first start of the first keeper that knows of this treats the store of the one before in the same way, once.
- A save the server had not decided about waits on after the look, and is asked again as before the stop. If the stop took its
  file, that save is the only place that still has it: what you save there next goes up at once, and the waiting one comes to
  the drive beside it as a copy.
- Opened from the map, a file whose save waits shows that save, also while the one in the folder is to check. If you write on in
  it, it stays one file. Neither waits for the other: the save goes when the server takes it, and your choice for the file in the
  folder is done when you make it.

What keeper does not see:

- A new file that was damaged while you saved it goes up as it lies there: nobody else has a version of it.
- Of a file that `keeper-cli files put --file` took without a connection, keeper notes only where it lies. Where the stop took or
  damaged that file before it was sent, nothing of it is sent, and nothing is said.
- An empty file is taken away before the drive's version comes, if no program is seen to have it open. What a program that keeper
  cannot see writes into it afterwards, having opened it before keeper's first look, is not kept.
- A file whose size and time are right and whose content is not is found only if it was written shortly before the stop. It
  is not sent in any case.
- On a volume that a program serves (FUSE), and wherever the flush at the end takes longer than a few seconds, an orderly end
  is not known, and the files are looked at once at the next start of the system.
- `keeper-cli` with a state of its own knows only what is held in that state.

In a terminal: `keeper-cli files check --drive <drive>` lists it, `--choose theirs|mine|read` with or without `--path` decides.
It names no private file, and none whose version on the drive this computer has not read, for that one may be private: those are
on the drive's card in the window alone.
