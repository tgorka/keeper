# Folder Sync

Keeper can keep a local folder in step with a git repository — a Forgejo
instance, GitHub, or anything else speaking the git protocol. It is built on
[gitoxide](https://github.com/GitoxideLabs/gitoxide), stores large files through
git-LFS, and ships both inside the app and as a standalone Linux daemon
(`keeper-syncd`).

> **tgdrive and neuradrive no longer sync this way (D-<n>, story 120.4).** From its cutover each
> drive is manifest rows in its domain and bytes in the object store the server names, held on a
> device by `keeper-files` (§22 is the read-only copy before the cutover, §23 a server's folder after
> it; D-42 says what a file that is not on the device looks like). keeper no longer offers a git
> folder whose domain took over. Their git repositories are frozen and archived as their history.
> Every other folder still syncs as this document describes until story 121.4 removes `keeper-sync`.

The design and its evidence live in
`_bmad-output/planning-artifacts/research-sync-2026-07-25.md` (research) and the
`AD-40 … AD-53` block of the Architecture Spine (decisions). This document is
the operator's view: what it does, what it deliberately does not do, and how to
diagnose it.

---

## 1. Prerequisites

**A `git` binary is required.** This is not a soft dependency.

gitoxide covers clone, fetch, checkout, status, the index, object and commit
creation, `.gitattributes` filtering, progress and cancellation. It does **not**
implement five things keeper needs, and upstream has declined to build the
largest of them (push: issue #306, closed `NOT_PLANNED` on 2026-07-22). Those
five shell out:

| Operation | Why gitoxide cannot |
| --- | --- |
| `git push` | Not implemented; explicitly not planned |
| `git worktree add\|remove\|prune` | gitoxide's worktree API is read-only |
| `git sparse-checkout init\|set\|reapply` | gitoxide never reads `.git/info/sparse-checkout` |
| `git gc` / `repack` | No maintenance module exists |
| `git merge` | No merge, reset, restore or switch workflow exists — and a fetch alone only moves the remote-tracking ref |

Additionally, `file://` and `ssh://` remotes make gitoxide spawn
`git-upload-pack` and `ssh` respectively — so a pendrive-to-server sync over a
local path also needs the binary present.

Requirements:

- **git ≥ 2.42** (for `sparse-checkout --cone` and `ls-files --format`).
- No `git-lfs` installation is needed. Keeper implements the LFS client itself.

If git is missing or too old, `CapabilitiesVm.sync` is false, every sync surface
is **absent rather than broken**, and the app says exactly what to install.
`keeper-syncd doctor` reports the same and exits with code 3.

---

## 2. Concepts

### Adopting a folder you already have

Pointing a profile at an **existing, non-empty** folder is the ordinary case and
works: keeper initializes a repository in place, attaches the remote, commits
what is there, and reconciles it with whatever the remote already holds through
the normal conflict path (§5). Nothing is overwritten and nothing is deleted to
make that happen. An empty folder is cloned into instead.

### Profiles

A **profile** binds one local folder to one repository. It is the unit of
configuration, concurrency, progress, logging and failure — everything keeper
reports names a profile. Profiles run concurrently and fail independently.

| Field | Meaning |
| --- | --- |
| `localPath` | Absolute path to the synced folder |
| `remoteUrl` | Repository URL (https, ssh, or a local path) |
| `branch` | Branch this profile tracks |
| `direction` | `bidirectional`, `pushOnly`, or `pullOnly` |
| `lane` | `main`, or `worktree` for the review lane (see §7) |
| `subpaths` | Repository subpaths to materialize; empty means everything |
| `excludes` | Extra exclusion globs on top of the built-in set |
| `removable` | The folder lives on removable media (see §6) |
| `volumeId` | Which volume it is bound to. Written by keeper, not by you (§6) |
| `lfsMode` | `materialize` (**default**), `pointerOnly`, or `disabled`; `disabled` never lets content go, `pointerOnly` always may, and `materialize` may for whatever its virtualization policy authorizes (§9) |
| `lfsThresholdBytes` | Files at or above this are tracked through LFS (default 4 MiB) |
| `lfsNever` | Globs that never go through LFS, whatever their size (default none) |
| `lfsPruneLocal` | Release local LFS objects once the remote holds them (default **true**) |
| `virtualPatterns` | Paths whose content may stay on the server: not fetched on arrival, releasable, and not a fault when absent (default none; see §9) |
| `virtualOverBytes` | Size floor for that policy, inclusive — and, with no permissive pattern in force from any source, the selector itself; `0` is no floor, so nothing stays away *for being large* — it decides nothing about a folder that named patterns (default `0`; see §9) |
| `releaseTtlMs` | How long content may stay after its release clock last moved; `0` disables (default 24 h) |
| `settleMs` | Quiescence window (see §4) |
| `tags` | Extra `Keeper-Tag:` provenance trailers |
| `agents` | Where this folder kept agents before they moved to keeper-hq: `{ subfolder }`, default `80-agents`; a folder file may set it as `[folder.agents]`. Since Story 108.2 it is read and kept, so a folder file that names it is not refused, and nothing acts on it; the form no longer sets it (DW-E108-2; `docs/agents.md` § *What left keeper with the agents' move*) |

### State

Persisted in `<data dir>/sync.db` (WAL SQLite, beside `keeper.db` and
`archive.db`): profiles, a durable **work journal**, a file-state cache, and this
installation's device identity.

The journal is what makes the reliability promise true. Every unit of network
work is recorded **before** it is attempted and cleared only once its effect is
durable. A crash between the two costs a repeat, never a loss — and any unit
left mid-flight is returned to the queue at the next start.

---

## 3. What a sync actually does

1. If the profile is on removable media, confirm the volume is attached. If it
   is not, **stop here** — see §6.
2. Scan the working tree — only the paths the watcher named since the last
   pass, unless something (an overflow, a rescan, the first pass of a run, a
   degraded watcher, the daily untracked sweep) means the whole tree
   is owed — discard anything excluded, and hold anything that is not
   demonstrably complete (§4).
3. Stage what settled, route oversized files through LFS (§8), and commit with
   provenance trailers (§10). The commit comes **first**: a merge meets a clean
   tree, and a pass that cannot reach the remote still records what changed.
4. Fetch from the remote — on its own five-minute clock, or at once when this
   pass committed something or a wake named a path; skipped when offline (the
   work is queued).
5. Apply what fast-forwards. Where local and remote both changed, resolve
   without asking (§5). A merge that cannot finish is undone before the pass
   returns; keeper never leaves `MERGE_HEAD` behind.
6. Transfer any LFS objects the commit queued.
7. Push — but **only** once step 6 has nothing outstanding. A commit *this* pass
   made, whose pointers name objects the remote does not have yet, is held back
   rather than published; a commit you made yourself with plain `git` is not
   tracked that way, which §8 spells out.

Local git — staging, committing, reading status — **never** requires the
network. Only fetch, push and LFS transfers do. Profiles are ticked
concurrently, and the walk, the first checkout and the prune plan run off the
async worker, so one folder's long pass does not hold another's.

---

## 4. Only complete files are synchronized

The hazard: you start a 3 GB download in Chrome into a synced folder, and a
naive syncer commits and uploads the half-written file.

Keeper applies four tiers. **Only the last one is a proof**; the others narrow
the window.

| Tier | What it does | Why it is not sufficient alone |
| --- | --- | --- |
| 0 — name and shape | Excludes known in-flight and lock-file conventions | `curl` and `wget` write their **final** filename from byte 0 |
| 1 — event trigger | Filesystem events; on Linux a close-write shortens the wait | A program can close and reopen a file; macOS has no close event at all |
| 2 — quiescence | Size, mtime, ctime and inode unchanged across a window | A writer that stalls longer than the window looks finished |
| 3 — open-writer veto | Linux only: one read of `/proc/locks`, asked by the gate of every path tier 2 clears | Almost nothing takes advisory locks; other users' processes are invisible |
| 4 — verify-on-read | `fstat`s the open descriptor before and after reading, and checks the first against the sample the gate cleared the path on | — this is the proof |

**Where tiers 3 and 4 actually run.** Tier 3 is consulted from
`StabilityGate::is_stable`, after tier 2 has answered `Stable` and before the
path is handed to the commit; a vetoed path stays *settling* and is looked at
again on the next walk. Tier 4 runs on the commit path itself:
`git::commit::stage_and_commit` reads every non-LFS blob through
`stability::read_verified`, and a file whose descriptor changed under the
read — or no longer matches the gate's sample — is left out of that commit,
named once on the folder's card, and committed on the next pass once it holds
still. The `verify` verb runs the same check over the whole tree. Before Epic
70 only the verb did, and the commit read was a plain `read`.

Tier 0 covers, among others: `*.crdownload` (Chrome), `*.part` (Firefox),
`*.partial` (rclone), `~$*` (Office), `.~lock.*#` (LibreOffice), editor swap
files, `.DS_Store` and `._*`, `.fuse_hidden*`, `.nfs*`, and — because Safari's
partial download is a **package directory**, not a file — the whole
`**/*.download/**` subtree.

**Quiescence windows:**

| Situation | Window |
| --- | --- |
| Linux, after a close-write | 1 s |
| Default | 5 s |
| Removable or network media | 10 s |
| Hard ceiling — the longest one set of bytes is held | 60 s |

The ceiling is measured from the last *change* to the file, not from the first
time keeper saw it: a file rewritten between every walk is never forced through
mid-write, and commits when its writer pauses for a window. A producer's
assertion (§9) or a rename prime is spent by the first look at the asserted
bytes and buys nothing for bytes written afterwards.

A file whose modification time is more than 10 s in the **future** is never
held: a machine with a broken clock would otherwise wedge it forever.

A path the walk found that git has never seen goes through the same four
tiers as any other, and tier 2's second look at it is the pass's own sample
of the path, not a directory walk: an index-only walk cannot see an untracked
path, so every commit-leg pass looks at the held paths git does not carry
itself, and a held path the walk cannot see is looked at rather than
forgotten (§21's sweep row). What that costs, per held unindexed path per
pass: two `lstat`s — one to sort the path (gone, a directory, refused,
ignored, or a file to sample) and one for the gate's sample — plus one probe
of the index and one excludes lookup, and for the path that stages, the
read the commit makes of it. A path that is gone is not sampled at all: the
first stat filters it before the gate, and `retain` forgets it. A path the
pass cannot judge — its parent lost its permission, say — is kept held with
a `warn` naming it and the error, never dropped and never a failed pass; the
next pass looks again.

### Two honest gaps

- **macOS has no tier 3.** `lsof` is far too slow to run per candidate,
  `libproc` needs root for anything outside your own user, and the only true
  close-write signal (EndpointSecurity) requires an entitlement granted by
  Apple. macOS therefore relies on tiers 0, 1, 2 and 4 with the 5 s window.
- **Tier 4 is the only guarantee.** If a file changes while being read, the
  path is left out of that commit and picked up by the next pass; the folder's
  card says so once, and the folder is never marked failed for it.

### iCloud placeholders

On macOS, keeper checks `SF_DATALESS` before opening any file and skips
placeholders. Opening a dataless file silently **materializes** it — without
this check, syncing a folder under iCloud Drive would drag your entire cloud
library onto the disk.

---

## 5. Conflicts are resolved without asking

Convergence never waits on a prompt.

When both sides changed a file, the remote revision keeps the canonical path and
your local revision is preserved as:

```
<name>.sync-conflict-<UTC yyyymmdd-hhmmss>-<device>.<ext>
```

Both are committed as ordinary tracked files, so every peer sees the same pair.
This is the Syncthing resolution shape, chosen because it is honest and
reversible where a content merge is neither.

**Modification always beats deletion.** A remote delete never removes a file you
just edited, and a local delete never removes a file someone else just edited.

Every conflict raises a non-blocking warning naming both paths. Nothing stops.

> For tgdrive and neuradrive no remote revision exists: a concurrent edit is kept as
> `keeper-files`' conflict copy (story 119.3), as the note at the top says.

### When keeper does ask

Only for conditions no policy can decide:

- a path the remote or a peer filesystem cannot represent (**you must rename**);
- storage quota exhausted;
- credentials rejected;
- a one-way review lane whose remote branch has diverged (§7) — where a human
  decision is the point, not a failure.

---

## 6. Removable media

The failure this prevents is the expensive one: unplugging a drive and having
that read as *"the user deleted 40 GB"*.

A profile marked `removable` is bound to the **volume**, not the path. Keeper
writes `.keeper-sync/volume.json` at the mount root and matches on its contents,
so re-mounting at a different mountpoint is still the same volume.

The binding is made **once**, the first time keeper sees the media: the marker
is minted if the volume carries none, its id is recorded in the profile as
`volumeId`, and the profile id is recorded in the marker. From then on that id
is what every scan compares against — which is what lets a *different* stick
mounted at the same path be refused (§6, `Foreign`) instead of silently synced
into. An existing marker is joined, never re-minted, so a volume already used by
another profile or another machine keeps its identity.

Two things are refused rather than adopted, both for the same reason — a marker
in the wrong place would make the pause that protects you unreachable:

- a folder that **is not there**. With the drive unplugged its mountpoint is
  gone, and adopting the nearest directory that does exist would mark the
  internal disk. Create the folder on the drive first.
- a folder on the **same volume keeper itself lives on**. A removable volume is
  by definition not the one holding keeper's own state; marking that one would
  bind the profile to the whole machine, after which nothing could ever read as
  detached. The profile says so and stays paused.

When the marker is absent the profile enters **`Paused (media absent)`** — a
normal state, not an error:

- the watcher is torn down;
- the journal is retained intact;
- **no deletion is staged, committed or pushed**;
- the tray and the UI say why.

Re-attach the drive and the profile resumes from the journal. An unmount during
a transfer aborts that operation as retryable rather than truncating it.

Repositories on removable media are opened with full trust **after** the marker
verifies the media is yours. This matters more than it sounds: on a directory
not owned by the current user, gitoxide's default reduced-trust mode **silently
discards repository-local filter configuration**, which would mean the LFS clean
filter never runs and a multi-gigabyte file gets committed raw into git history
with no error at all.

---

## 7. Review lanes — the bot-to-human airlock

> For tgdrive and neuradrive this airlock is gone: an agent writes the drive itself, in the drive's
> own domain, after a person's approval the server checks, and no device or branch carries the
> change (story 120.2; `syncular/README.md` § *An agent's write*).

A profile with `direction = pushOnly` and `lane = worktree` is designed for
autonomous agents.

Keeper switches the profile's checkout to a generated branch
`keeper/<profile>/<id>` (`git switch -c`; it is a branch in the profile's own
working tree, **not** a linked worktree — the `git worktree` verbs exist in the
shim and are not used). The agent writes there. Keeper commits with
`Keeper-Source: bot` provenance and pushes **that branch only** — never the
base branch, and **never a force-push**. The handoff to a human is a pull
request, whose number and URL are recorded and surfaced.

If the lane's remote branch has diverged, keeper stops and warns rather than
resolving. That is deliberate: the whole point of a lane is that a human decides.

---

## 8. Large files

**LFS is mandatory above the threshold, and this is not tuning.** gitoxide has
no streaming object read — reading a 3 GB blob means a 3 GB allocation — so
large content must never become a git blob.

Files at or above `lfsThresholdBytes` (default 4 MiB) are tracked automatically:
keeper maintains `.gitattributes` and commits it with provenance. The bytes move
through keeper's own LFS client, streamed and hashed in a single pass, never
buffered.

### Keeper owns `filter.lfs.process` in its own repositories

Keeper's own staging path invokes no filter — it writes the pointer blob and the
worktree file's stat directly. The registration exists for the *other* git in
the folder: the one a human runs by hand.

That registration has to claim `filter.lfs.process`, not only
`filter.lfs.clean`/`smudge`. **git prefers a `process` driver over a
clean/smudge pair regardless of which scope each was defined in**, and
`git lfs install` writes `filter.lfs.process` into `~/.gitconfig`. So on every
machine that has ever had the real git-lfs — every developer's — a repository
-local clean/smudge pair is silently outranked and never runs.

What answers instead is git-lfs, which fetches objects itself and, when it
cannot resolve one, dies mid-protocol. Under `filter.lfs.required=false` git
absorbs that and writes **zero bytes** — for that path and every remaining path
in the same checkout. One object missing from the server is enough to empty an
entire fast-forward's worth of media.

`required` stays `false`, but for a narrower reason than before: keeper's filter
answers a per-path failure with `status=error` and stays up, so git falls back
for one path instead of emptying the rest. What `false` still buys is that a
worktree whose keeper binary has moved remains checkout-able, as pointers,
rather than hard-failing every git command in the folder.

Keeper watches the helpers this registration starts — a `git` that cleans or
smudges a tracked path in the folder starts one (a `status` over a changed
media file does; a `log` does not), and it waits between requests by design —
and names a stuck one: each helper holds a locked `.git/lfs/helpers/<pid>`
marker it touches on every request, and the hourly *helper look* (§21) counts
the live ones, removes a dead one's leftover, and warns once — with the count,
the oldest's idle time, the git it is waiting on and the process that ran that
git — when one has had no request for 30 minutes. It never kills a helper: the
helper belongs to a git keeper did not start, and that git holds state (an
index lock, a half-written index) that ending its filter would not release
cleanly, so the warning names the process to quit instead.

Two guards sit behind it:

- **A file that is empty while its pointer names non-zero bytes is never
  staged.** There is no editing sequence that produces that pair, and committing
  it replaces every peer's only reference to the real object with a reference to
  nothing.
- **`keeper-syncd verify --remote`** asks the server whether it actually holds
  every object the pointers name. See below.

### Verifying the half that loses data

`keeper-syncd verify` checks that every pointer in the worktree names an object
*this machine* still has — except where the folder's virtual-file policy
authorizes that content to stay away. Those paths are counted and reported as
virtual (`N virtual`, `verified[].virtual` in `--json`) instead of being called
a fault, because that is the normal state of a folder that keeps pointers.

The policy in force is read from the `.keepervirtual` standing in the
**worktree**, never from `HEAD`, and a `virtualPatterns` list on the profile or
in a folder TOML layer above it replaces the file's list wholesale where it
carries at least one permissive line of its own (§9) — so what is in force may be
neither committed nor in that file at all. (Protections, the `!` lines, are the
union of every source and are never dropped.)

Two folders excuse nothing whatever else is true: one whose `lfsMode` is
`disabled`, and one no source has said anything about — no `.keepervirtual`, no
`virtualPatterns` and no `virtualOverBytes` floor — **unless** its `lfsMode` is
`pointerOnly`, which is itself the folder saying every tracked path may keep its
pointer. A `pointerOnly` folder therefore needs no `.keepervirtual` and no
`virtualPatterns` to have its absent objects excused. That is the only fact the
mode replaces; a `pointerOnly` folder earns the other three per path exactly as
every other folder does, and its excused paths are counted in the same
`virtualPaths` number.

An excuse needs every fact that is free, and misses none of them:

- the **index** carries a pointer for that path whose oid and size are the ones
  on disk, which is what tells a checkout's committed pointer from a
  pointer-shaped file somebody saved by hand;
- the path is **authorized** to stay away — either the policy says so, or the
  folder's `lfsMode` is `pointerOnly`, which says so for the whole folder;
- the object is genuinely **absent** from this machine's store rather than
  sitting there truncated;
- and where the folder's remote is a **directory this machine can see**, that
  store holds the object. Without this one the division of labour below is
  false for an external drive, whose remote half asks nothing at all. A drive
  that is out is absence rather than failure, and leaves the excuse to the
  facts above it.

Everything unproven is still reported. That is the half answerable without a
network.

`keeper-syncd verify --remote` asks the other half, and it is the one that finds
permanent loss: a pointer whose object never reached the server is a valid git
blob, a clean `git status` and a green folder, while the content exists on
exactly one machine in the world. Nothing in the sync path notices — the push
gate that should have prevented it is precisely what is being checked.

It transfers nothing: one batch round trip per few hundred objects, using the
`download` operation because its per-object 404 is the server saying "I cannot
serve this". A non-empty result exits non-zero so a cron wrapper sees it.

### The second local copy, and `lfsPruneLocal`

On the machine where content originates, every LFS file whose worktree holds the
real content exists **twice**: once in the worktree, and once in
`<git-dir>/lfs/objects` as the byte-identical object the clean path streamed
there to compute the pointer. (`objects/` is the store proper; beside it the
same directory holds `incomplete/` for a download that can resume, `tmp/` for
the scratch an atomic publish goes through, and `helpers/` for the live filter
helpers' markers — the last is keeper's own and `git-lfs` never reads it.) A path whose worktree bytes are the pointer is the
inverse case — there the store object is the *only* local copy of the content
(§9). That copy is unavoidable at stage time — the bytes have to be read and
hashed — but it is not needed forever. Measured on a 211 GB archive: 215 GB of
worktree content plus 215 GB of store objects on one 920 GB drive.

keeper releases it on a successful sync — `lfsPruneLocal` is **on by
default**. An object is released only when **all** of these hold:

1. **The journal references no transfer for it.** Not an inference from ref
   positions — keeper's own durable record of what it still owes. This also
   keeps prune from fighting the engine, which re-cleans an object it still owes
   an upload for (observed: delete one mid-upload and it is back within a
   minute).
2. **The worktree still holds the real content**, at the recorded length and not
   pointer text. This is what makes the release cheap to undo — the object is not
   the only local copy, the *file* is — and it is the condition `git lfs prune`
   cannot express, which is why its known failure mode (deleting objects for
   staged files, git-lfs#5636) cannot occur here. It is also the clause that
   keeps this and virtual files (§9) off each other's ground: a path holding
   pointer text fails it, so a virtual path is **never** a prune candidate and
   the two features can never contend for the same byte.
3. **The remote is known to hold the object.** Enforced, not inferred: the
   object's oid must carry a `synced_at_ms` memo in the ledger — written when
   its upload unit completed and the path still named that object, or when
   `verify --remote` got a per-object affirmative from the server. A returned
   push is *not* taken as proof: an audit once found 16 objects (8.0 GB)
   missing on the server under two folders that both reported a clean sync.
   An object nothing ever confirmed stays in the store, whatever else is true.

The prune runs on a pass in which an LFS upload completed, and otherwise at
most once an hour — never on every successful pull. It is a plan over every
tracked path, and a pull that moved no object cannot have made one releasable.

The honest trade: the drive stops being self-sufficient. Every file the worktree
still holds is intact, but restoring one it later loses now needs the network —
and so does a path whose content has been released, which holds pointer text and
nothing else (§9). Set `lfsPruneLocal = false` on a machine that has to recover
without one — the object store then stays a complete local copy, at roughly
twice the disk.

It was off by default until 0.8.12, and the reason for the change is what the
three conditions above already prove: the copy is redundant, and rebuilding it
costs one local read of a file that never left. As a default it was the wrong
way round — the cost was paid silently and continuously by every originating
machine, while the benefit only ever appears on a machine that is offline *and*
has lost a worktree file. A store written before the change is carried over once
by a marked migration in `db.rs`; a `false` set afterwards is an opt-out and is
never rewritten.

A failure to release is logged and never fails the sync — reclaiming space is
housekeeping.

### A resume does not re-read what this process already hashed

A resumed download must still produce a digest over every byte, including the
ones it did not fetch this time, so `resume_offset` reads the whole `.part` back
and re-hashes it. Correct, and not cheap: a 970 MB partial on an external drive
is about fourteen seconds of reading before a single new byte is asked for.

On a link that interrupts often that cost is paid on every retry and it **grows
with progress**, which is what made a folder get slower the longer it ran.
Measured over 44 GB pulled through a 240 kB/s tunnel: three partials above
600 MB, all resuming repeatedly, and an effective rate that fell from the link's
own 300 kB/s to a fifth of it.

The hasher is now kept in memory when a transfer is interrupted, and handed back
**only** while the partial is exactly as long as it was when the state was taken.
Nothing here rewrites a partial in place — a download appends and nothing else —
so equal length means equal bytes; and the finished object's digest is still
checked against its oid before the file is committed, so a wrong prefix cannot
pass, only fail late. A restart falls back to reading, which is the honest answer
there: `Sha256`'s intermediate state has no serialized form.

### The filter's output is buffered, and why that shows up as energy

Content reaches git through the filter's stdout, and `std::io::Stdout` is a
`LineWriter`: it flushes to the last newline in every write it is handed.
Binary content has newlines all through it, so nothing coalesces — a large
object crossed the pipe in `io::copy`-sized mouthfuls, each one a syscall and a
wake for git on the other end.

That is invisible in a CPU column and plain in an energy one. A folder syncing
all day was measured at **8 200 context switches a second against 3% CPU**, with
about two idle wakeups a second — not a timer problem, an I/O-shape problem. The
filter now gathers its output in 256 KiB buffers, which is safe only because
every response already ends in an explicit flush; the protocol has to flush,
because git waits on it.

This is a reduction, not a cure. A folder moving tens of gigabytes over a slow
link is expensive because of the bytes, and no amount of buffering changes that.

### The rule is recorded per extension — which is why `lfsNever` exists

The decision is per file and by size, but the rule keeper writes into
`.gitattributes` covers the whole **extension** (`*.mp4`), so siblings are
covered and the block stays small on a media folder. That is the right trade in
a media folder and a trap in a mixed repository: one 300 KB note crossing the
threshold writes `*.md filter=lfs`, and from then on every note in the
repository is an opaque pointer — no diff, no merge, no blame.

Lowering the threshold to catch bulk media makes that outcome *more* likely, not
less. `lfsNever` is the escape hatch:

```toml
lfsThresholdBytes = 262144        # 256 KiB — catch bulk media
lfsNever = ["*.md", "*.txt"]      # ...but never the formats you read as text
```

Same dialect as gitignore: a pattern with no `/` matches its basename at any
depth, a pattern containing `/` is anchored at the repository root. A malformed
glob is refused at startup rather than ignored — an opt-out that silently does
nothing is how a note ends up an opaque pointer months later.

The trade-off it accepts is real, and it is the reason this is the user's call
rather than a built-in list: a matched file stays an ordinary git blob however
large it grows, and gitoxide has no streaming object read. Exclude formats you
need to diff, not formats you happen to have a lot of.

- **Downloads resume.** An interrupted transfer restarts from where it stopped,
  and the digest of the existing prefix is carried forward.
- **Uploads do not resume.** The LFS `basic` adapter has no resumable upload in
  the specification, `tus` is experimental and upload-only, and `multipart` is a
  proposal with no implementation anywhere. An interrupted upload retries from
  zero.
- **Every object is verified** against both its SHA-256 and its expected byte
  count, in both directions. A mismatch discards the staged bytes rather than
  resuming from a poisoned prefix.

### A pointer is never published ahead of its object

A pointer is ~130 bytes naming content by digest and carrying none of it, so a
commit pushed before its objects have been transferred produces the one failure
nobody observes: git accepts the push, the remote reports itself up to date, and
the next peer to clone checks out a tree of text stubs with no error anywhere.

So the push waits. While a folder owes the remote any object, its push is
**held** — the Sync view shows the folder as syncing and each affected file says
what it is waiting for — and it is released as soon as a sync pass finds nothing
outstanding. That check runs at the start of every pass rather than only when an
upload reports in, so a crash between the last upload and the release cannot
strand a folder holding a commit it is allowed to publish. Nothing is lost while
it waits: the commit is durable locally and the objects are in `.git/lfs`.

**The promise covers the commits keeper makes, which is narrower than it sounds.**
What the push consults is keeper's own queue of outstanding uploads, and that
queue only ever learns of an object from a commit keeper staged. A commit *you*
make with plain `git` (*Working in the folder with plain `git`*, below) runs
through the same clean filter and files the object into the same store — but it
queues no upload, so the gate has nothing to count, and the next push publishes
that pointer while its bytes are still only on your machine. Nothing afterwards
compares the pointers in history against the objects the remote holds, so keeper
does not notice later either. Hence the practical rule: **let keeper commit your
large files.** Save them and leave them; the sync that stages a file is the sync
that owes its upload. Committing a large file by hand is the one remaining way to
put an unbacked pointer on the remote.

### A held push says why, and the credential's return re-arms it (Story 102.2)

A stopped upload still counts toward the push gate — that is what keeps a pointer
off the remote — so what matters is what stops one, and what starts it again.

- **The account's credential.** A drive set to *Use my account* (or to a
  repository source) asks the account for its token on every fetch and push.
  When the account is signed out, its forge connection gone, or the keychain
  would not answer, the unit stops with that sentence (`SyncError::Credential`,
  recorded per journal row as `cause = credential`; a rejected token is `auth`).
  Such a unit is **re-armed** — put back in the queue — when that credential
  comes back: signing in to the account or reconnecting its forge re-arms the
  drives on the account, connecting a repository source re-arms the drives on
  that source, and any unit of a folder that reached the remote re-arms that
  folder's own. A drive on another source, or on its own keychain token, is
  left alone, and a credential the account merely produced — its background
  sync — re-arms nothing. Each row is re-armed at most three times
  (`db::CREDENTIAL_REARMS`) before it is left for a person; a person's Retry
  resets that. Rows stopped by a release before this one carry no `cause` and are
  recognised by the sentence they were written with. An upload of an object the
  server already holds completes without a transfer, so the owner's tgdrive —
  held two days behind an object Forgejo already had — publishes on the first
  pull after the sign-in.
- **A held push names its cause.** When no upload is still moving, the folder's
  error is *Publishing is on hold until `<file>` reaches the remote, and its
  upload stopped: `<the reason>`. Retry all stopped puts every stopped transfer of
  this folder back in the queue.* — never the generic "needs your attention".
  It appears the moment the last upload the push waits on stops — the push is
  not run again while it waits, so nothing else would say it — and it outranks
  any later failure of the folder: a pull or a download that fails afterwards
  keeps its own notification, but the folder's sentence stays the held push's
  until something actually moves. It is withdrawn when a Retry, Retry all or a
  returning credential puts the upload back, and is read off the journal again
  when keeper starts.
  The Sync view offers **Retry all stopped** beside it (and on the *Stopped
  retrying* heading): one call, `sync_retry_all_parked`, which requeues every
  stopped unit of the folder and folds identical stopped work (the same download
  stopped a thousand times) into one row. A folded row's request survives it: the
  row that stays takes the higher urgency and the requested path, so a file a
  person asked for is still delivered under *pointer-only*. Stopped work is never
  folded into a download already running — that transfer read its path when it
  started — so a request beside a running copy of the same object stays its own
  row and is delivered from the store once the bytes have landed (a restart
  folds the pair, keeping the request). Two requests for different paths that
  share one object are never folded into each other, by Retry all, a re-arm or
  a restart: a row carries one path, so each request stays its own row and the
  second file is delivered from the store the first one filled. The *Stopped
  retrying* list puts stopped uploads first, so the one holding the push is
  never folded away.
- **A merge owes uploads too.** A merge keeper makes stages its conflict copies
  and resolutions with the same clean filter a commit does, so a copy of a path
  the folder's rules filter becomes a pointer. Every path the merge carries beyond
  this machine's own tree — what it was told to add and what git staged by itself,
  a pointer the other side added included — whose pointer names an object in this
  folder's store queues its upload before the merge commit is written, and the
  push waits for them like any other. Before this a merge's conflict copy could be
  published without its bytes — Marta's merge `8e237b7` on neuradrive.
- **A download the server has no object for** (a per-object 404) is healed from
  this folder's history when it can be: the path, and for a conflict copy the
  file it was copied from, are looked up in every commit `HEAD` reaches; then
  every object this copy holds is searched for a plain blob of exactly the right
  length — a file committed under an earlier name and moved since — at most
  100 000 objects per attempt (`git::history::HISTORY_SEARCH_OBJECTS`), the next
  attempt resuming where the last stopped (a WARN says so). A blob counts only if
  its sha256 *is* the object. Found, the upload the server is owed is written to
  the journal **before** the bytes go into the store — the store is what makes
  the download read as done — then the bytes are stored and synced to disk (the
  file, and the directories naming it), and only then is the upload released and
  the Activity list shows the file as *Restored from history*. An interruption
  anywhere in between leaves the owed upload in the journal, and the next sync
  pass finishes it, checking the stored bytes' length and sha256 first. Bytes
  that are missing or provably wrong are restored from history again, replacing
  wrong ones only once the verified copy exists; a file that **cannot be read**
  is never treated as wrong — it is kept as it is, and the upload stops with the
  read's own error, retried on its own after a backoff and by **Retry**. A
  rename into the store that fails removes nothing either: the file already
  under the object's name stays as it is, the verified copy is kept at
  `.git/lfs/unpublished/<oid>` (removed once a later publication succeeds), and
  the unit fails with the rename's error. An upload whose object has gone from
  the store later anyway — removed by hand, or cut short — is rebuilt from
  history before it is sent, whenever history holds the bytes.
  Otherwise the unit stops with a sentence naming the LFS server, the file and the
  device whose commit published the pointer (its `Keeper-Device` trailer) — the
  device that has the bytes. The background sweep no longer queues the same
  download again on every scan while a stopped row of it stands; a person's Retry
  asks again. The log line `lfs transfer failed` names the profile.
- **The owed upload survives a power cut on a Mac.** `sync.db` is opened with
  SQLite's `fullfsync` and `checkpoint_fullfsync` on every connection (the app,
  `keeper-syncd` and the shell's reads alike; `db::open`), so on Apple
  platforms its syncs are `F_FULLFSYNC`, a flush of the disk's own cache, as
  the store's are (`File::sync_all`). Without them SQLite's sync is a plain
  `fsync` there, which leaves the bytes in that cache: a power cut could keep
  the healed object, possibly on another disk, and lose the upload owed for it.
  The cost is latency: a full flush waits for the disk to empty its cache, which
  is slower than an `fsync` by an amount that depends on the disk (not measured
  here), and `sync.db` now pays it on every sync it makes — under
  `synchronous = NORMAL` that is each WAL checkpoint (about every thousand pages
  written), plus the commit of a repair's owed upload, which runs
  `synchronous = FULL`. Ordinary commits make no sync and cost nothing more.
  `keeper.db` and `archive.db` keep SQLite's default. Other platforms have no
  such flush and are unchanged.

Still deliberate: a unit stopped for any other permanent reason — a path the
remote refuses, a 403, a changed setting — waits for a person's Retry. A sync pass
alone does not re-drive it.

### Where the objects actually go

The LFS API is always HTTP, even when git is not, so how keeper reaches it
depends on the remote:

| remote | endpoint | credential |
|---|---|---|
| `https://…` | derived, or `lfs.url` / `remote.<n>.lfsurl` from `.lfsconfig` | the profile's stored token, as HTTP Basic |
| `ssh://…`, `git@host:…` | the `href` `git-lfs-authenticate` names over ssh, else derived — `.lfsconfig` outranks both | the `Bearer` that command mints; the stored token only when the named host *is* the ssh host |
| a filesystem path, `file://…` | none — the objects are copied store to store — unless `.lfsconfig` names a server | none; the stored token if `.lfsconfig` named a server |

**An ssh remote needs no stored token.** `git push` over ssh authenticates with
your ssh key, and keeper asks the same server for an LFS credential the same way
the `git-lfs` client does: `ssh <host> git-lfs-authenticate <path> upload`.
Forgejo and Gitea answer with a short-lived `Bearer` JWT they sign themselves and
the endpoint to spend it at. keeper caches it briefly per repository and
operation — they send no expiry although the token really does expire, so keeper
imposes its own — and re-derives it whenever the server rejects one. The ssh call
runs with `BatchMode=yes`, no password prompts, no askpass and a connect timeout,
so it can never block a background sync on a passphrase or host-key prompt.

**The endpoint is the server's answer; your token is not.** The `href` keeper
contacts is whatever the server named, checked only for being `http(s)` — the
server is the authority on where its own API lives. On Forgejo and Gitea that URL
is built from `AppURL`/`ROOT_URL`, which is a *different* setting from
`SSH_DOMAIN`, so an install whose web name differs from its git-ssh name
legitimately names a different host and keeper follows it (both are disclosed in
[egress.md](egress.md)). What does not follow it is your credential: the profile's
stored token is attached only when the named host equals the ssh remote's host. A
server that mints its own `Bearer` is honoured wherever it points; one that names
a foreign host and mints nothing gets an unauthenticated request rather than a
token you stored for somewhere else.

If the remote has no `git-lfs-authenticate` at all — a plain bare repository
behind a login shell — keeper falls back to the derived HTTPS endpoint with the
stored token. If the remote *does* have it and refuses (LFS switched off, or your
key lacks access), the folder says so and quotes the server's own words, because
that message is the only diagnostic these servers give. A handshake that cannot
reach the server at all is a connectivity condition instead, and is retried like
any other.

**A filesystem remote has no LFS server** — unless the repository names one. A
pendrive is the case that matters (§6): `git push` has always copied its own
objects into such a remote, and keeper now does the same for the content the
pointers name, straight between the two `lfs/objects` stores, verified on arrival.
Without that a pendrive carries a tree of stubs — which is what it used to do.
The exception is `.lfsconfig`: a repository whose `lfs.url` or
`remote.origin.lfsurl` names an LFS server has settled the question, so keeper
talks to that server over HTTP with the profile's stored token even though the git
remote is a path on disk. That is git-lfs's own precedence and it is deliberate —
someone who names a server beside a pendrive meant it — but it is also why "a path
remote reaches no network" holds only in the absence of that file.

Against Forgejo specifically, keeper works around several server behaviours: the
LFS media type must be the first value in `Accept` (or the server returns 415);
the `Content-Range` total is computed incorrectly, so only the start byte is
trusted; and range offsets are parsed as 32-bit, so resume above 2 GiB falls
back to a restart.

### Working in the folder with plain `git`

keeper registers itself as the repository's `lfs` clean/smudge filter
(`filter.lfs.clean` / `filter.lfs.smudge` in `.git/config`) — whichever keeper
executable is running, the app or the daemon, since both answer
`lfs clean|smudge` on the same code. That is what lets you use ordinary `git`
inside a synced folder: `git status` stays clean — the property the whole design
rests on — a `git checkout` restores real content rather than pointer text
**wherever this machine holds the object**, and a commit you make by hand stores
a pointer and files the object into keeper's store, exactly as keeper's own
commits do. Where the object is not here the checkout leaves the pointer text in
the worktree instead: keeper hydrates nothing on read, and materializing is an
explicit verb (§9).

Two bounds on that, both worth knowing before you rely on it.

**Until 0.6.4 the app-registered filter did not work at all.** The desktop binary
registered itself and had no such subcommand, so every invocation failed — and
because the filter is registered as *not required* (below), git could not tell a
failed filter from an absent one and stored the bytes it was handed. A folder set
up by the app before 0.6.4 could therefore have committed a large file raw, and
read every LFS-tracked file as modified for no visible reason. Nothing repairs
such a commit retroactively; the filter simply behaves from here.

**A commit you make by hand is not covered by the publication gate.** The clean
filter stores the object, but only a commit keeper stages records that the object
is owed to the remote — see *A pointer is never published ahead of its object*
above. Committing a large file yourself and letting keeper push is the one way to
publish a pointer whose bytes never leave your disk.

The filter is registered as **not required**, deliberately. If the keeper binary
moves, git still works — checkouts simply yield pointer files, which is
recoverable. A required filter would instead hard-fail every git command in the
repository.

**A `git lfs install` elsewhere on the machine is ignored inside managed
folders.** That command writes an `lfs` filter driver into your *global*
`~/.gitconfig` — including `filter.lfs.process`, the long-running protocol — and
keeper drops every `filter "lfs"` section that does not come from the
repository's own `.git/config` before it reads a single file. It does this in
memory: your `~/.gitconfig` is never edited and keeps working for every
repository keeper does not manage. `filter.lfs.process` is also removed from the
repository's own config, where `git lfs install --local` would put it.

This is not tidiness. Until 0.8.9 such a driver took over completely: gitoxide
answers with the first `filter "lfs"` section it finds and does not merge keys
across scopes, so the global one hid keeper's `clean`/`smudge` *and* its
`required = false`. A `process` driver that cannot be launched — and on a desktop
launch `PATH` is Finder's, which does not include Homebrew's `git-lfs` — then
failed every `status` with `Process handshake with command … "git-lfs
filter-process" … failed to fill whole buffer`. Nothing committed, so the index
was never rewritten, so the next pass re-read the same file: the folder was stuck
for good. It is the same `git lfs install` whose hooks keeper already declines to
run (it drives `git` with `core.hooksPath` pointed at a path that cannot exist).

`lfsMode = pointerOnly` leaves excluded paths as pointer files. It is one of
keeper's three levers over LFS traffic — the others are `subpaths` and §9's
virtualization policy, which since story 56.10 is asked before anything is
fetched — while git's own sparse checkout reduces **none** of it, because git-lfs
is entirely sparse-checkout-unaware. Such a file reads clean regardless: handed
bytes that are already a pointer, the clean filter re-emits them unchanged rather
than storing them and naming *that*, so the worktree text and the blob in the
index stay the same object. Byte-for-byte, not re-rendered — a pointer written
with a different but legal spelling would otherwise change the blob's hash and
the file would read as modified forever.

---

## 9. Virtual files

A clone can hold an LFS-tracked path as metadata only: the worktree carries the
committed pointer, the content stays on the server, and keeper fetches it back
when somebody asks for it. That state is called **virtual**. This chapter is the
operator's view of it — what the states mean, what decides them, what a release
refuses to do, and what this deliberately does not attempt.

None of it is a filesystem trick. A virtual file *is* the pointer git already
committed, which is both the reason the design works and the cost it accepts;
the last two sections say so plainly.

> For tgdrive and neuradrive a virtual file is not a pointer: it is a manifest entry whose bytes are
> in the object store, and nothing is at its path on a device where it is not (D-42). This chapter
> describes folders still synced through git.

### The four states a row can be in

`EntrySyncStatus` (`browse.rs`) is the engine's answer for one path and
`FilesSyncStatusVm` is its wire spelling. Three of its eight variants are this
feature's, beside the ordinary `synced`; the remaining four — `waiting`,
`excluded`, `notInRepository` and `unknown` — are other chapters' business:

| state | glyph | what keeper says about it |
| --- | --- | --- |
| `synced` | a check mark (`Check`) | nothing — a synced file has no story |
| `virtual` | a cloud (`Cloud`) | "This file's content is not stored on this computer — only a placeholder is, so it takes up almost no space. The size shown is the content's." |
| `materializing` | an arrow into a line (`ArrowDownToLine`) | "keeper has this file's content queued to download to this computer." |
| `materialized` | a drive (`HardDrive`) | "This file's content is on this computer. keeper may release it again later to free the space, and can fetch it back." |

Those sentences are composed in Rust, in one function, and the app renders them
rather than writing its own. Each is also its state's accessible name.

**Shape carries the distinction and colour never does.** Two states that differ
only in hue are two states somebody eventually reads as the same thing, on a bad
monitor or with the common form of colour blindness. So each of the eight states
carries its own glyph and its own label — both maps are injective across all
eight — while the tone map deliberately **collides**: four states share
`text-faint`. Tone is emphasis, never information, and a reader who cannot tell
two tones apart loses nothing, because the difference was never carrying any.

`materializing` is **indeterminate, and says so**: the mark is a
`role="progressbar"` carrying no `aria-valuenow` at all, and that absence is the
state. keeper does not know how far a queued download has got and will not
invent a percentage.

A `virtual`, `materializing` or `materialized` path **travels**. Deleting one is
not a local space decision, and the confirmation says so in the same words it
uses for any other file that syncs: *"This file syncs, so deleting it here
removes it from every machine that syncs {profile_name}."* — the profile's own
name, which is not necessarily the folder's. Only an excluded path, and one in no
repository at all, are local-only.

Two edges follow from where those states are decided. **Only files reach
`virtual`, `materializing` and `materialized`** — the probe answers nothing for a
path that is not a file, and the classifier requires a non-directory before it
will say `virtual` — so a **folder** holding nothing but virtual content reads
`synced`. And **exclusion is decided first**, a profile's own pattern beating
everything else, so an excluded path reads `excluded` whatever its bytes are: a
virtual path inside an exclusion draws the local-only delete confirmation, not
the one above.

### How a path becomes virtual

The policy lives in **`.keepervirtual`** at the repository root, committed like
any other file and read from the **worktree**, never from `HEAD` — what applies
is the policy standing in the folder, not the one the last commit happened to
carry. An absent file is silence, not a fault — but only a genuinely absent one.
Any other failure to read it — a permission bit, a directory standing at that
name, bytes that are not UTF-8 — faults that folder's verify with `could not read
<path>: …`, which is not the quoted-pattern message below and so is easy not to
recognise.

It is not called `.keeperignore` because "ignore" is the wrong verb: these paths
are tracked, committed and wanted, and only their bytes may stay away. It plays
`.lfsconfig`'s role — the repository's intent, which a machine's own
configuration may override.

Same dialect as gitignore:

- a pattern with no `/` matches its basename at any depth;
- a leading `/` anchors at the repository root;
- a trailing `/` covers the subtree below it;
- a `!` line is a **protection** — this content stays here — and gets an
  implicit subtree expansion that positive lines deliberately do not;
- `\!` and `\#` escape a real filename beginning with either, and `#` is a
  comment in the file only, never inside a TOML array.

One departure, and it is the one worth remembering: **a protection wins
unconditionally**, rather than by being the last match. Protections are also the
**union** of every source, while a positive list from a higher tier replaces the
file's list **wholesale** — so what is in force may be neither committed nor in
that file at all. The boundary is worth stating exactly, and it changed in story
56.14: the override is decided on the **permissive half alone**. A
`virtualPatterns` list that parses to at least one *positive* line replaces the
file's positive list entirely; a list carrying nothing but `!` protections
replaces nothing, and its protections simply union in with everyone else's. That
is AD-123's rule in one sentence — a policy edit may widen what may leave and may
never narrow what is kept — and the older reading broke it in the worst
direction: one machine restating one exception installed an empty positive list
and silently un-authorized the whole committed zone, which `verify` then reported
as missing objects. `.keepervirtual` itself, `.lfsconfig`, `.git/`, `.keeper/`
and git's own control files — `.gitattributes`, `.gitignore` and `.gitmodules` —
can never be virtual whatever any pattern says; a virtualized `.gitattributes`
would break LFS routing for its whole subtree.

`virtualOverBytes` is a size floor under the whole policy: below it a path is
materialized whatever matched it. When **no permissive pattern is in force from
any source** it is also the **selector** (story 56.16) — a size is a statement
about which files may stay away, so a folder whose only virtualization setting is
a floor authorizes every LFS path at or above it, and `tier` reports `SizeFloor`
for that state. A committed `.keepervirtual`, or a profile list with a positive
line, takes that job back: the floor never widens a zone some source already
named, and inside such a zone it keeps its older job of holding the small ones
back. It defaults to `0`, which is no floor: nothing stays away **for being
large**, and that is the whole of what a zero says. It decides nothing about a
folder that named patterns — with `virtualOverBytes: 0` and a committed
`.keepervirtual` covering `40-media/**`, `tier` is `PatternFile`, the folder is
consulted on every verify and every release sweep, and everything under that
pattern stays away. Only where no source named anything either does a zero leave
`tier` at `Unset` and the folder unconsulted. So putting the floor back to `0` is
not how a folder is made to stop virtualizing: the pattern that named those paths
is what decides them, and it is the line to remove.
The boundary is **inclusive**, so a file exactly at the floor is eligible. It
comes only from the profile tiers, because gitignore dialect has no spelling for
a size.

Three bands result, and the middle one is the one operators ask about. With
`lfsMode: materialize`, `lfsThresholdBytes: 262144` and `virtualOverBytes:
1048576`:

```
< 256 KiB          not LFS at all — stored in git, always present locally
256 KiB … 1 MiB    LFS-tracked (uploaded to the server) AND kept on this computer
>= 1 MiB           LFS-tracked and a placeholder — fetched when it is opened
```

That is the intended shape rather than a gap: the floor is a *local space*
decision and the LFS threshold is a *transport* decision, and they are allowed to
disagree. Under `pointerOnly` or `disabled` there is no middle band, because
neither mode both tracks a file and keeps its content here.

Precedence, ascending:

```
.keepervirtual  <  stored profile row  <  <folder>/.keeper/keeper.toml  <  <folder>/.keeper/keeper.<host>.toml
```

The folder files outrank the row keeper stored because they are resolved on
**every** read of that profile and are never written back: the row is what the
app last saved, the files are what the folder says now, and a value the folder
keeps stating keeps winning. Both files sync, the per-host one deliberately.
Note where it lives — `<folder>/.keeper/keeper.<host>.toml`, inside `.keeper`
rather than beside it.

**A malformed pattern is refused with the pattern quoted**, as typed, before any
anchoring rule has touched it:

```
invalid .keepervirtual pattern "media/[": …
```

and the message names the source carrying it: `.keepervirtual` for a line in the
file, `virtualPatterns` for one in the profile or a folder TOML layer. A typo in
a file every clone shares and a typo in one machine's own configuration are
different problems and deserve different words. The refusal happens wherever the
policy is compiled, which is every consumer above — a folder's verify line, its
sync pass, a release request or sweep, and the Files pane's listing — and it is
contained to that one folder either way: the daemon reports it on that folder's
line and carries on with the rest. There is no process-wide startup abort, and
one folder's bad pattern stops nothing else.

A line that is only punctuation — a bare `!`, `/` or `!/` — is not refused but
dropped like a blank line, reported nowhere and not counted as that source having
stated a policy at all, which costs most on a protection the operator believes
they wrote.

**Editing the policy never deletes a byte.** Nothing in it deletes, prunes,
dehydrates, truncates or rewrites any worktree content, and nothing in it ever
will: a policy edit is allowed to change an *answer*, never a file. That is not
a style preference. It is git-lfs#3092, where a pattern change dropped content
that existed nowhere else. Only per-object proof ever authorizes deleting a
byte, and it is taken at the moment of the deletion.

**The policy authorizes; it does not instruct** — but it has four consumers, and
one of them runs before a byte is fetched. `verify` asks whether an absent object
is a fault or the ordinary state of a folder that keeps pointers (§8); its answer
there is one of the four facts that excuse an absent object, every one of which
has to be free (§8). The **arrival** path asks before it publishes or downloads
anything and skips both for a path the policy authorizes, which is what makes
"do not fetch the big ones" mean it rather than fetching them and calling them
virtual afterwards — so the policy *is* a download filter, and has been since
story 56.10. The **release** door asks it twice, once about the folder before any
path is named and once per path (both below). And the **Files pane** asks it per
materialized row, to decide whether that row counts a deadline down or carries a
word instead. Two folders excuse and authorize nothing whatever else is true, and
they are §8's two: one whose `lfsMode` is `disabled`, and one no source has said
anything about — no permissive pattern in force from any source and no positive
`virtualOverBytes` floor, so `tier` is `Unset`.

What the policy still never does is delete. A `Virtual` answer makes content
*eligible* to be given back; only a release takes it — `dehydrate`, or the sweep
— per object, and only after every refusal below is proved. The whole-profile
lever is still `lfsMode = pointerOnly` and the coarse per-path one is still the
profile's `subpaths`; the policy is the fine one, and the only one a repository
can commit for every clone.

Story 56.16 has two consequences for a folder whose **only** virtualization
setting is a size floor, and both are behaviour its owner will see. **`verify`
stops calling it faulty**: its tier is `SizeFloor` rather than `Unset`, so absent
objects at or above the floor are counted as virtual instead of reported as
missing. For somebody who set the floor deliberately that is the report finally
agreeing with the configuration; for somebody who set it while the setting was
inert, it is a signal that goes quiet. **And the release sweep arms for it**: the
folder now passes the mode gate below, so local content past its `releaseTtlMs`
becomes eligible to be given back. That is the point rather than a side effect —
a folder that may never let go can never become light — and *eligible* is the
whole of it: every individual deletion still proves its own case per object,
through every refusal in *What a release refuses to do* below.

### What a release refuses to do

Removing a path's content is the one operation in this chapter that can destroy
data, so it proves its case before it writes anything, and the proof is the same
whether you asked for it or the sweep did.

Before anything about the path is asked, a release is gated on the **folder**,
and two of the three modes answer there alone. `lfsMode = pointerOnly` lets
content go by configuration — every path in such a folder is virtual on purpose,
so no policy is compiled and no file is read. A folder with large-file support
off refuses `LfsDisabled`. The default `materialize` mode is neither answer: its
policy is compiled here, and the folder is refused `AlwaysMaterializes` only
where that policy **authorizes nothing at all** — no permissive pattern in force
from any source and, since story 56.16, no positive `virtualOverBytes` floor
either. That is the state the refusal was always about, and its old reasoning is
intact for it: a folder that may keep every path would re-materialize this one on
the next pass, so the release would be undone and the fetch spent twice. A
`materialize` folder that authorizes *something* has no such answer to give and
releases, as it has since story 56.10 — and because story 56.16 brought the bare
floor inside that question, a folder whose only virtualization setting is a floor
now passes this gate where it could not before.

The same compiled policy is then asked again per path, at the **committed
pointer's** size rather than the worktree's, so the answer is the same before and
after a release: a path it does not authorize refuses `NotVirtual`, which names
the pattern list to add a line to rather than the folder's mode to change. Every
one of these answers on the request door and in the sweep alike, before the hash,
before the question to the server, and before the open-file question.

Behind those two gates, six more per-path refusals, all values of the one enum
`ContentRefusal` that `AlwaysMaterializes`, `LfsDisabled` and `NotVirtual` belong
to, carried by `SyncError::Refused`. Each is a distinguishable value a caller
branches on rather than a line in a log:

| refusal | the condition |
| --- | --- |
| `Modified` | the file does not hold the content this folder committed, or what stands there is not a regular file |
| `Pinned` | somebody asked keeper to keep this one |
| `UnprovenOnRemote` | nothing has confirmed the server can serve the object |
| `Open` | another program has the file open |
| `OpenUnknown` | this machine cannot tell whether anything has |
| `AlreadyPointer` | there was no content here to remove — the one refusal that repairs rather than declines |

`Modified` is decided by **hashing** the bytes — length first, then SHA-256 —
never by comparing timestamps, so a same-length edit cannot slip through; it is
also the answer when what stands at the path is not a regular file at all — a
directory, a fifo, a socket, a device node or a symlink — settled by one `lstat`
before any hashing starts. `Pinned` is checked **twice**: once before the two
expensive proofs, the hash and the round trip, and again with nothing at all
between that check and the deletion. `AlreadyPointer` is not a failure and exits
`0`; every other refusal exits `1`. It is also the one refusal that is not inert,
and its two callers differ: through `dehydrate` it refreshes that path's index
stat, which is the documented repair for a release interrupted between the rename
and the re-stat, while the sweep reaching it retracts the stale ledger row
instead — best-effort, and never for a pinned row. Every other refusal changes
nothing on disk.

The remote proof is asked per object at the moment of the deletion: one LFS
batch call using the `download` operation, because a per-object 404 there is the
server saying it cannot serve this. The answer has to carry a `download` action
with an href and an exactly matching size. Everything else — a transport
failure, a refused batch, a repository the credential cannot see — collapses to
*not proven*, which is a refusal and never a retriable fault.

**There is no trust-the-local-store escape, and its absence is deliberate.** The
store copy cannot be a precondition: `lfsPruneLocal` deletes the store object
precisely when the worktree holds the content (§8), so a rule that leaned on the
store would be leaning on the thing the other feature removes. The one local
shortcut is a **filesystem remote's own** object store, proved per object.

`.lfsconfig` still outranks it: a repository that names an LFS server has settled
where the question goes, and that server's answer decides. The store is asked
when there is no server keeper can actually address — either no `.lfsconfig` at
all, or one whose named endpoint cannot be reached from a path remote. Before
this, such a folder refused `UnprovenOnRemote` for ever and could never release
anything. It is still fail-closed in the direction that matters: a store that
does not hold the object at exactly that size keeps the local copy.

**Where the operating system cannot answer "is this file open" without racing,
keeper refuses rather than guesses.** On **Linux** it can be asked, and keeper
asks it: `/proc/<pid>/fd` is read in-process — no `lsof`, no process spawn, no
new dependency, no `libc` — and a descriptor is matched to the target by
**device and inode identity**, taken by `stat`ing the magic link so procfs
resolves it straight to the open file's inode. That is the kernel's own answer
rather than a parsed text snapshot, and it is why a deleted-but-open file's
` (deleted)` suffix, another mount namespace's path prefix, a hardlink and a
`..` or symlink spelling of the same path are all non-issues. Both hosts answer
the same way from the same code: the `keeper-syncd` daemon, and the desktop app
when it runs on Linux.

On Linux, `closed` therefore means something exact: **no process whose
descriptor table keeper is permitted to read holds this file open.** `/proc/<pid>/fd`
is readable only by the process's own user, so a program running as another
user — root included — is a blind spot, and that narrowing is stated here rather
than discovered. It is an accepted cost with a reason. Demanding *total*
completeness would make the answer *cannot tell* on every Linux machine that has
ever booted, because pid 1 alone guarantees an unreadable table — which is the
refuse-everything outcome this whole section used to describe. And this
particular refusal is not what the no-data-loss guarantee rests on: the content
proof and the per-object remote proof are. A release is a `rename(2)` and never
a truncation, so a program that already has the file open finishes reading it
undisturbed; the harm from a missed opener is that its *next* open reads ~130
bytes of pointer text, and the content it wanted comes back by asking for that
path again — materialized from the server whose ability to serve that exact
object was proved a moment earlier, in the same release. Not from the local
store: `lfsPruneLocal` is on by default and releases the store copy precisely
when the worktree holds the content, so a materialized path is exactly the state
in which there may be no local copy left to fall back on.

Every blind spot that is not that narrowing **refuses**, and the list is short
and deliberate: no procfs at all, or one with no resolvable `/proc/self`, so
keeper cannot even establish whose process table it is reading; a `/proc/<pid>`
keeper cannot enter, where it cannot tell "somebody else's process" from "a
process hidden from us" — the `hidepid=1` shape, on which keeper therefore
refuses **every** release, correctly, because it can see that processes exist
about which it knows nothing; a descriptor table that stopped enumerating
part-way, because a table that was not finished was not examined; and a target
that cannot be `stat`ed. Each of those answers *cannot tell*, which is
`OpenUnknown`, which declines.

`hidepid=2` is **not** on that list, and the distinction is worth stating
because the intuitive reading is the wrong one. That setting makes other users'
`/proc/<pid>` directories invisible rather than merely unreadable, so an
unprivileged keeper enumerates only its own user's processes — and reads every
one of them in full. So it answers *closed* there, and that answer sits inside
the sentence above rather than contradicting it: what disappeared from the
listing is exactly the set whose descriptor tables keeper was never allowed to
read.

**On macOS the probe lives in the `keeper` shell crate
(`crates/keeper/src/macos_open_probe.rs`, wired behind
`keeper_files::local::Probes`; `keeper-folder` stays `unsafe`-free and returns
`Unknown` outside Linux).** It inspects open vnode file descriptors via
`libproc` (`proc_listpids`, `proc_pidinfo`, `proc_pidfdinfo`), captures one
`(vst_dev, vst_ino)` snapshot per `release()` sweep pass via
`Probes::open_pass`, compares device IDs in `u32` (so Darwin sign-extended
`MetadataExt::dev()` matches `vinfo_stat::vst_dev`), and still fails closed to
`OpenUnknown` on any probe error, truncation, or unclassified blind spot
(decision 2, (R2), D-42). Processes owned by other users that return `EPERM`
from `PROC_PIDLISTFDS` are classified with `PROC_PIDT_SHORTBSDINFO` (flavor 13,
64 bytes) and skipped when their UID differs (matching Linux's other-user
rule); per-fd `PROC_PIDFDVNODEINFO` `EPERM` on another process (`pid != own`,
e.g. same-UID system daemons such as `routined`) is skipped as a documented
blind spot alongside other-user processes and `NSDocument`/`mmap`-only handles
(unlinking rather than truncating leaves existing readers intact). Any
`PROC_PIDLISTFDS` `EPERM` on the caller's own UID, any `EPERM` on the caller's
own PID, any short read, truncation, or failing to see the caller's own PID
answers *cannot tell* (`Unknown`) and keeps the bytes. `lsof` and external
`libproc` wrapper crates are still avoided. **On Windows, iOS, and Android the
answer remains *cannot tell*, so both `dehydrate` and the release sweep still
refuse `OpenUnknown` there.** An ordinary folder never reaches the question at
all — its mode refuses first.

When a release does go through it publishes with a `rename(2)` and never a
truncation. The pointer is written to a sibling temporary file, given the
target's own mode, and renamed over the path — `rename(2)` leaves descriptors
already open on the old inode reading the old bytes, so a program part-way
through the file finishes reading the file it opened. `set_len` or a truncating
open would not: a reader would see the content vanish under it, and truncating a
file another process has `mmap`ed delivers SIGBUS. Immediately before the rename
the file is re-`lstat`ed against the size, the mtime and, on unix, the inode
recorded earlier in the pass, so any movement becomes an integrity error with
nothing published. After the rename the index entry's stat is refreshed; without
that the index still carries the content's stat while the file is ~130 bytes, and
`git status` reports the path ` M` forever. A crash between the two is repaired
by asking to release the path again.

### Two release clocks, and which one applies

Which clock measures a path is decided by where its content came from, and it is
recorded rather than guessed. keeper's ledger — the `materialized` table, keyed
by profile and path — carries `at_ms` (when the content landed), `last_used_ms`
(when keeper last served it), `synced_at_ms` (when the remote was observed
holding that path's object), `local_origin`, and `release_at_ms` (an instant
somebody named for this one path, and `NULL` on every row nobody has named one
for, which is nearly all of them).

* Content that **arrived from the remote** and was never modified here is
  measured from `last_used_ms`, falling back to `at_ms` where keeper has never
  served it. keeper's own timestamp, never the filesystem's `atime`.
* Content **this clone authored** is measured from `synced_at_ms`, the instant
  the remote was observed holding it — and a `synced_at_ms` that is `NULL` means
  the path is **not eligible at any age**. Not zero, not the epoch, not
  absent-from-the-remote: never observed.

The second is stricter because those bytes may exist nowhere else. A file you
wrote that has not reached the server is on one machine in the world, and no
window makes deleting it acceptable. Editing a confirmed file puts it straight
back into that state: the write sets `local_origin` and clears `synced_at_ms`,
because the new bytes are not the ones the server agreed to.

`synced_at_ms` is written from exactly two places and both are per-path facts —
an upload unit's completion, which re-checks that the path still commits that
object id before writing anything down, and the per-object answer of the audit
that asks the server, written only once the server has actually been asked. It
is deliberately **never** written at a profile's success edge: "this folder
synced" says nothing about any one path inside it.

A single path can also carry an instant somebody named, instead of inheriting
the folder's window. `keeper-syncd materialize <profile> <subpath> --for 2h`,
and the same choice on a Files row, write an absolute `release_at_ms` against
that one path, and from then on that is the instant the sweep reads. It
**replaces** the folder's window in both directions rather than bounding it:
two hours against a twenty-four-hour folder means the path goes twenty-two
hours sooner than everything around it, and a week against the same folder
means it stays six days longer. It is deliberately not a floor, not a ceiling
and not a `min`/`max` blend of the two clocks — somebody who asks for a file
*for two hours* has said what they want, and a window they never set is not a
better answer than the one they gave. The pin still outranks it absolutely,
because a pin is checked before any clock is looked at: a pinned path carrying
a deadline an hour in the past is not a candidate, and is never even asked
about.

What a named instant does **not** do is move the locally-authored rule. The
provenance question above is asked first and unconditionally, so a path this
clone wrote that nothing has confirmed the server holds is still **not eligible
at any age** — chosen duration or not. That ordering is the whole point rather
than an accident of where the code fell: if a deadline could be honoured over a
`NULL` `synced_at_ms`, then `--for 1m` would be a way around the one barrier
that exists to stop keeper deleting bytes that live on exactly one machine, and
the barrier would be worth nothing to the person it protects. The instruction is
also spent the moment it is served — a release clears `release_at_ms` along with
the content — so a path materialized again later starts on the folder's window
again, rather than being instantly eligible off a deadline already in the past.

### `releaseTtlMs`, the per-pass budget, and when the sweep runs

`releaseTtlMs` is the window — how long content may stay after its clock last
moved. It defaults to **24 hours** and is settable on the profile row and in
either folder-TOML layer. **`0` disables releasing entirely**, and it does so
before any window is armed, so switching it back on later starts a fresh window
rather than firing on the next sync. A non-zero value under a minute, or one
over ten years, is **refused rather than clamped**, with the value named and `0`
offered as the way to turn releasing off: this knob never existed before, so
every out-of-range number is one somebody typed. A window between a minute and an
hour is accepted and then honoured no more often than hourly, because the look
gate below re-arms an hour ahead on every pass that runs — so a short window is
not a way to see the feature work sooner.

**And `0` stays `0` for a path somebody named a deadline for.** A per-file
instruction does not resurrect the sweep in a folder whose automatic release is
switched off: the window is never armed and the pass returns before it reads a
clock, so nothing is released, and the row goes on reading `Manual`, the word
for an indefinite window, which is still the truth about it. That direction is
deliberate rather than a case nobody thought about. The documented meaning of
`0` is *keeper deletes nothing here on its own*, and a per-file deadline that
punched through it would make that knob unsafe to lean on — for exactly the
operator who set it because deletions in that folder were unacceptable, and who
would discover the exception as missing bytes. A folder with no clock has no
window for a deadline to override. The instruction is still recorded against the
path, and it starts being honoured the moment the folder's window is switched
on.

A pass is bounded by two ceilings rather than one — `RELEASE_BUDGET_OBJECTS`
(32) and `RELEASE_BUDGET_BYTES` (1 GiB). The count bounds **attempts** and is
checked before one, because the sweep runs inside the reservation the sync tick
already holds, and a pass walking forty thousand eligible paths would hold it
for minutes and starve the folder's watcher. The byte ceiling is checked
**after** an attempt, deliberately: the proof reads every byte of every
candidate before anything is deleted, so a count alone permits thirty-two
four-gigabyte files — 128 GB of hashing in a pass that is meant to be
housekeeping. Reaching it **stops** the pass rather than skipping the object,
because skipping would make anything larger than the whole budget permanently
unreleasable. A rotating per-profile cursor makes "the next pass takes the
remainder" true even when the first thirty-two always refuse. One residual, and
the code states it rather than leaving it silent: the accumulator adds
`row.size_bytes.unwrap_or(0)`, so a ledger row written before this feature
existed contributes nothing to the gigabyte, and a pass made of them is bounded
by the thirty-two-object count alone.

**The automatic sweep rides the first successful sync after the window expires,
and is never itself on a timer.** Nothing inside the engine schedules it: no
thread, no interval and no in-process timer — two schedulers over one git
repository produce concurrent index locks — and that edge is also the moment
keeper has just proved it can reach the remote it would have to fetch the
content back from. (A `release` **task** is a second, explicit driver for the
same sweep, and §14 covers it — including that with no release task stored,
nothing in this section changes. keeper does ship a `.timer` unit, and what it
triggers is that task's one-shot verb, not this pass.) So **a folder that never
syncs never releases anything** on the success edge,
and neither does a paused one. Two further gates: the sweep is asked at most
once an hour, and on its first sight of a profile **in this run** it arms that
window and returns nothing. First sight is per run, not once in the folder's
life — the map that remembers it is in memory on the engine — so a freshly added
folder, a resumed one, and one whose daemon or app has only just started each arm
a fresh hour and release nothing on that pass. And it declines entirely for a
folder whose own configuration is **faulted**: either layer, `keeper.toml` or
`keeper.<host>.toml`, unreadable, failing to parse, carrying one unknown or
refused key, or failing validation. It does not fall back to the deleting
24-hour default — one bad key elsewhere in that file must not be discovered as
deletions.

A sweep failure never fails a sync. The whole pass's result collapses into one
warning; inside it every candidate's error is logged and skipped, and a refusal,
which is the expected answer for most candidates, is not even that.

A materialized row carries the **deadline**, not a countdown: the wire field is
an absolute epoch-ms instant, because a countdown is the one string Rust cannot
own — it is stale the instant it is serialized, while an instant stays true
without anyone re-asking. Where nothing is counting, the row carries a word for
why instead — it is pinned, its authorship is unconfirmed, the window is
indefinite, the folder's mode keeps *this path* (`materialize`, with nothing in
its policy authorizing that path to stay away), or the folder's large-file
support is off while the ledger rows it had survive — and exactly one of the two
is ever present. The last two both draw the same word, `Kept`, and it is the
sentence beside it that tells them apart: keeper keeps the reasons separate
because telling the owner of a `disabled` folder that it "is set to keep
large-file content" is false of the folder and points at a setting that reads the
other way. The pane ticks once a second, and only while some row is actually
counting.

Automatic release on that success edge runs wherever the folder authorizes
something: in a `pointerOnly` folder always, and in a `materialize` one for the
paths its policy authorizes — which, since story 56.16, includes a folder whose
only virtualization setting is a `virtualOverBytes` floor. A folder that
authorizes nothing at all declines the whole sweep, and the decline is a debug
line, so no surface will tell you why nothing happened.

There are now three ways content is released, and they share one body. This
success edge is the automatic one. Releasing **by hand** is `dehydrate` and the
**Release** action on a materialized row. And releasing on a **schedule you
choose** is a `release` task (§14), whose three modes — `off`, `manual`,
`scheduled` — decide what happens to this success edge as well: `manual` stops
it riding the sync, `scheduled` leaves it running and adds a schedule, and with
no release task stored at all nothing here changes.

### The verbs

| verb | what it does |
| --- | --- |
| `ls-files [profile] [--remote]` | what this clone actually holds, per LFS path; `--remote` adds the per-object question to the server |
| `materialize <profile> <subpath> [--for <duration>]` | fetch one path's content, waiting for the transfer if the object is not here yet, and optionally keep it for a stated time rather than for the folder's window |
| `dehydrate <profile> <subpath>` | release one path's content, leaving the committed pointer |
| `pin <profile> <subpath>` | keep one path's content whatever the sweep says |
| `unpin <profile> <subpath>` | withdraw that instruction |

Two behaviours worth knowing before you script either of the first two.
`ls-files --remote` propagates the audit error, so a server that cannot be asked
fails the whole read-only command — and because the JSON document is printed once
after the loop, `--json --remote` then emits no document at all; missing objects,
by contrast, are reported and leave the exit code alone. And `materialize` on the
**command line** does not hand its transfer to anybody else: it drains what it
queued before it returns, and exits non-zero if the bytes did not arrive. The
**app's** door still queues and returns, because the app's own engine is the
supervisor that will deliver it and a UI must not block on a four-gigabyte fetch.

`--for` takes a whole number of minutes, hours or days — `30m`, `2h`, `1d` — and
`0`, which means indefinite: the path is on the folder's own window and nothing
else, which is what the verb has always done with no flag at all. The two are
not quite the same instruction, and the difference shows on exactly one row.
**No flag** says nothing about retention, so a deadline this path is already
carrying is left standing — that is what keeps `materialize` unchanged for every
script and every internal caller written before this existed, the copy planner
among them, which hydrates a path only so a `copy` can read real bytes and has
no opinion about how long it stays. **`--for 0`** is somebody saying
*indefinitely* out loud, and it withdraws such a deadline. On the ordinary path,
which is carrying none, the two do the same nothing.

Anything else is refused before the command runs at all, in one
sentence that names those forms and quotes back what was typed: `1w`, `2`,
`-1h`, `1.5h`, `2 h`, `0m`, the empty string, and a number of days so large the
product overflows are all the same refusal, taken by the argument parser before
a profile is opened or a pointer is looked at. That is the same habit as
`releaseTtlMs` being refused rather than clamped — a duration is the kind of
thing a script gets wrong once, and hearing about it before any bytes move
costs nothing, while a `materialize` that fetches four gigabytes and *then*
argues about its flag costs the whole transfer.

`--json` is a **global** flag and works on either side of the subcommand. §13
carries the wording contract — the lines each verb prints and the JSON field
names — and is the authority for that. Its refusal list is wider than this
section's, which covers only what a release refuses.

In the app the same operations are row actions, and a row's state decides which
it offers: **Materialize** on a `virtual` row, **Release** and **Pin** on a
`materialized` one, and nothing at all while a row is `materializing` — the
answer to "it is already coming" is to wait. Two vocabulary notes, worth having
before you go looking for something that is not there: the app says **Release**
where the CLI verb is `dehydrate`, and the app has no Unpin, because nothing on
the wire carries a **boolean** a toggle could read: the row learns that it is
pinned only as Rust's own word in `release.hold`, which cannot tell a control
which way it is about to go. `keeper-syncd unpin` is the door back out.

**Materialize** now offers the same choice at the click. Right-clicking a
`virtual` row opens the verb into a submenu — 1 hour, 8 hours, 24 hours,
indefinitely — and every one of them is the same command with a different
duration, so there is no second verb to learn and no dialog to dismiss. The
promoted icon control in the hover cluster keeps the single meaning it has had
since it was first drawn — fetch it and say nothing about how long — because an
icon has no room for four words and a control that silently picked one of them
would be worse than one that picks none. That is the CLI's no-flag case, and
the submenu's *Indefinitely* is its `--for 0`; the four choices and the button
are one command with one argument, not two verbs.

### What `ls`, `du` and other programs see

~130 bytes of pointer text. That is a real cost, it is accepted, and it was
chosen rather than discovered: **it is the only representation `git status`
tolerates**, because the pointer *is* the committed blob. Any other worktree
content is a modification forever, and every alternative fails on exactly that —
a sparse file, or a zero-filled file of the true length, is different bytes; an
extra key inside the pointer changes the blob's object id, a content change
wearing an annotation's clothes; and an xattr-identified stub does not survive
`cp`, `rsync` or `tar` without opt-in flags, so it becomes an anonymous file
after one copy.

keeper's own surfaces do not repeat that lie about a path whose content is away:
both report the size and object id the **pointer** names rather than the length
on disk. `ls-files` reads the pointer out of the **index**. The Files view parses
it out of the **worktree** file, and only for a row it has already marked
`virtual` or `materializing` — an excluded, untracked or waiting row that happens
to hold pointer text keeps its own ~130 bytes and carries no object id, and a
materialized row never reaches the substitution at all, because its bytes are not
a pointer. A virtual row shows the content's size because that is the fact worth
having; it is `ls` that is telling you about a placeholder.

### Finder and `ls` integration is closed, not pending

keeper will not make virtual content appear at its true size in `ls` or in
Finder. That is a **closed** question on macOS and a deferred one on Linux, and
the reasons are recorded as **D-2** in `docs/decisions.md` so they are not
re-asked every time somebody sees Dropbox do it:

- **macOS File Provider** has the right semantics and the wrong storage. An
  `NSFileProviderReplicatedExtension` keeps its domain under
  `~/Library/CloudStorage/<Provider>`, and there is no API to virtualize a path
  the *user* chose — which is the only kind of path a synced folder has. Nor can
  keeper mark its own files: `SF_DATALESS` *"may not be set or unset from user
  space"*. Kexts are policy-dead.
- **FUSE on macOS fails the licence firewall.** macFUSE forbids redistributing
  binaries bundled with commercial software and its kext is closed; fuse-t is
  free for personal use only. keeper's dependency policy is permissive-only and
  both fail it.
- **`fanotify` HSM on Linux is immature.** It needs kernel ≥ 6.14 and
  `CAP_SYS_ADMIN`, `mmap` materializes whole files because the page-fault hook
  was merged and backed out, directory events risk a filesystem-freeze deadlock,
  and every read re-fires the event because the planned BPF suppression is
  unimplemented. Revisiting it needs the page-fault hook and BPF event
  suppression both to land.
- **No on-read hydration, on any platform.** A `grep -r`, Spotlight, a backup
  agent or a `du` walking the tree would hydrate everything in it. keeper
  already took this side once, for iCloud placeholders (§4).

Linux is deferred with its shape recorded: a read-only FUSE **mirror** mount,
never a virtualization of the worktree itself.

The same rule holds inside git. A `git checkout` of a path whose object this
machine does not have yields the pointer text and leaves it there, which is
recoverable; nothing hydrates behind your back. Materializing is an explicit
verb, and that is the whole of it.

---

## 10. Provenance

Every commit keeper makes carries trailers, so *"where did this come from"* is
answerable from a clone alone, offline, with no keeper installed:

```
sync(tgdrive): 3 added, 1 modified

Keeper-Profile: tgdrive
Keeper-Device: Dev Laptop (01JQ8Z3K7N4YB2XR6W5V9TMCFD)
Keeper-Origin: delectra
Keeper-Source: watch
Keeper-Agent: keeper-sync/0.3.0
Keeper-Tag: drive
```

`Keeper-Source` is `watch`, `manual`, `cli` or `bot`. The device id is minted
once per installation; the label is editable and the id is not. By default the
git author email is a non-routable `sync@<device-id>.keeper.invalid`, so history
is attributable without publishing a real address — override it per profile if
you want a real one.

Provenance rides git's own metadata rather than a sidecar file precisely so it
cannot drift the first time someone uses plain `git`.

### A commit a caller writes: `Engine::commit_paths`

The nightly memory consolidation and the weekly skill curator commit through
`Engine::commit_paths`: one commit of exactly the paths it asks for, under its
own subject and, after the block above, closed trailers (`Memory-Origin`,
`Source-Session`, `Approval-Record`). It never undoes a file:

- Under the folder's lane and off the async executor, every path must land on
  itself under the folder's root — which is then held open, its `.git` held
  open with it, so a root or a folder on the way swapped for a link, the whole
  folder swapped for another checkout, or another `.git` put in its place
  inside it, redirects nothing and publishes nothing — and no written or
  moved path, nor the `.gitattributes` a large
  file's rule needs, may be another or inside another. The branch `HEAD`
  names and its commit are read once: every written path, every moved file
  and every declaration the caller read must be, in that commit and on the
  disk, what the caller read. A folder moves only with every file that
  commit holds under it guarded, and only while the disk holds nothing else
  under it: one the caller did not read — added since, committed or only put
  on the disk — moves nothing, and stays where it was put with the folder.
  Anything else refuses the request with nothing changed.
- The commit is built from that commit's tree and the requested bytes alone —
  not the disk, not the index, whose other staged entries stay staged — with
  a large file's LFS object stored and its rule added to `.gitattributes` in
  the same commit. A record of it, and of the uploads it will owe, goes to
  `.git/keeper-commit-paths.json`, synced.
- Every byte the disk will get is read, the guarded files and what a moved
  folder holds on the disk are read again, and then the caller's fence is
  asked, right before the branch moves from exactly that commit to the new
  one in one compare-and-swap: the only publication.
  The re-read is right before the publication, not one step with it: a guarded
  file that changes in the instant between them (one hash pass) does not stop
  it. Nothing on the disk or in the index changed before it, and a request
  refused there owes the remote no upload: uploads are queued only once it
  published. A refused request drops its record only from the `.git` it
  began with: one put in its place keeps its own.
- Then the disk and the index follow the commit, path by path, each only where
  `HEAD` still holds the commit's version — read once, right before the files
  follow: a commit you made before that read, taking it back, stays yours; one
  landing in the instant after it can have the commit's files written over its
  own, and stays in the history under them — and the path still holds what was
  there before. A file is moved aside, checked and replaced, executable if the
  commit says so — or as you set it, when you changed only its executable bit
  — only where nothing took its place, so a save made meanwhile stays,
  uncommitted, yours; a file a move or a deletion takes away whose executable
  bit you changed stays where it is. The index is changed under its own
  `index.lock` from its read to its write: a `git add` at that instant is
  refused, never lost.

A process killed on the way leaves the record. When the engine opens, and
before any pass walks, pulls or commits the folder, a record whose commit
`HEAD`'s history does not reach — by the commit graph, never by commit dates —
is dropped: nothing of it is anywhere. One whose commit it reaches is finished
the same way, its uploads queued and any file it was staging (named
`.keeper.<request>-<n>.tmp`, which no commit takes in) removed. A path `HEAD`
no longer holds as the commit does is settled against what `HEAD` holds
there now, mode included, and it completes only where whose everything at
the path is can be told: the commit's own new file — still linked under its
staging name, holding the commit's bytes and the executable bit the commit
gave it — is removed where you took the commit back or committed the path's
deletion; the old file it had moved aside goes back where you took the
commit back and nothing took the path, and is removed where you committed
the path's deletion, so the file is not brought back; where you saved a file
there, yours stays and the old one is removed. The old file is removed only
while it holds the bytes and the executable bit it was committed with, read
right before it goes: one you saved over, or whose bit you set or cleared —
beside an empty path, your own file or the commit's, before the settling
began or while it ran — stays. An executable bit is never moved from one
file to another: modes are held, never transferred. Where whose a file is
cannot be told — the path holds the commit's bytes with nothing to say the
commit put them there, or `HEAD` holds a third version while anything of
the commit's is still there, or you took the commit back with another mode
than the one it replaced, or took it back after removing the old file it had
moved aside, or you set or cleared the executable bit of the commit's file or
of the old file beside it, or saved over that old file — or a file of yours
cannot go back, nothing is removed: the files stay as they are, each with its
bit, the old one beside the path as `.keeper-displaced-<request>-<n>`, and
the record with them, and the folder commits nothing until you settle the
path: put there what you want — `git checkout -- <path>` for what `HEAD`
holds, nothing for a deletion; to keep the commit's bytes, commit them; or
put the bit back as it was — and remove the old file kept beside it unless
it should go back (with the bit you gave it). A settling run again holds
again with every file and bit where you left them, one a kill stopped after
it moved the commit's file off the path to `.keeper-taken-<request>-<n>`
included: that file goes back first. A kill inside that move back, after the
file got the path's name and before it lost its own, leaves one file under
both names, and the folder holds until you remove the `.keeper-taken-…` name
— only when it is the same file as the path (`ls -i` shows one inode number
for both); a different file under that name is the commit's own, kept
because a file of yours took the path. A change to the old file in the
instant between keeper's last look at it and its removal is not seen. A
record whose commit or history cannot be read is not known to be either;
like any record that cannot be settled it stays, the folder's card says so,
and the folder commits nothing until it is. Authored commits are made on
Linux and macOS only.

---

## 11. Offline behaviour

Offline is a normal state, not an error.

- Local git keeps working. Changes are detected, staged and committed.
- Fetch, push and LFS transfers are queued in the journal.
- Retries use exponential backoff with full jitter (2 s base, 10 min ceiling).
  The jitter is not cosmetic: it stops every profile — and every machine —
  retrying in lockstep the instant a server comes back.
- Connectivity is **observed from outcomes**, never polled. There is no
  reachability probe and no captive-portal heuristic.
- Work that became due while the app was closed runs on the first tick after it
  reopens.

The status line reports what is waiting, e.g. `tgdrive — offline, 12 waiting`.

### The half-offline case: a connection that neither works nor fails

Being offline is easy to handle because it announces itself. The expensive case
is a socket whose peer has gone — a laptop that changed networks mid-object, a
NAT mapping that expired, a link that stopped passing packets — because nothing
is delivered and no error arrives either. Without a timeout that transfer waits
forever, and since the engine runs one operation per profile and returns
in-flight units to the queue only at startup, everything queued behind it waits
with it. Observed on a folder pulling 53 GB: nine downloads sat in `running` for
sixteen hours, backoff long expired, 95 units behind them, not one byte written.

Transfers therefore bound **silence**, not duration: an established connection
that delivers nothing for 60 s fails as a network error and is retried with the
usual backoff, while a transfer that keeps delivering bytes may run for hours —
which multi-gigabyte objects on a slow link genuinely do. A total request
timeout would have to be longer than the longest legitimate transfer, and would
therefore be useless for catching a stall. Connecting is bounded separately, at
15 s.

A third knob lives beside them: an idle **pooled** connection is kept for at
most 20 s rather than `reqwest`'s default 90 s. Keep-alive is worth having — an
LFS batch and the download it authorises are two requests seconds apart — but a
pooled connection is only an asset while the peer still has it, and reusing one
the far side has forgotten costs a whole read timeout before anything is even
attempted.

That last one is a hypothesis rather than a diagnosis, and it is recorded as
one: throughput on a folder was seen decaying over hours (300 kB/s after a
restart, 25 kB/s an hour later) and restored by restarting the app every time. A
fresh process has an empty pool, which fits. Accumulated backoff does not
(nothing was waiting on a clock when measured), and neither does a resource leak
(67 MB, 62 threads, four sockets after an hour). If the decay outlives this, the
cause is elsewhere — and a 20 s window is still the better default.

All three live in `keeper_sync::http`, which serves the LFS batch and transfer
legs, the forge API and the phone's push. Two legs are **not** that client and
are bounded separately: the git **fetch** runs on gitoxide's own transport,
whose connect timeout keeper sets to the same 15 s and whose silence keeper
bounds with a ten-minute deadline around the whole fetch (a stalled fetch is
interrupted and classified as a network failure); and the desktop **push** is
the `git` binary, which every keeper invocation runs with a ten-minute deadline
and `http.lowSpeedLimit=1000 / http.lowSpeedTime=60`, so a transfer that drops
below 1 kB/s for a minute fails the way an LFS stall does. A folder whose fetch
fails for a network reason — a refused connection, a timed-out connect, a
dead peer — is `Offline`, logged once when it enters that state and once when
it leaves, and an offline folder does not walk its tree until a unit is due.

---

## 12. Progress and warnings

- **Tray glyph.** Monochrome template icons distinguished by shape, never
  colour — the system recolours them for light and dark menu bars, so colour
  cannot carry meaning. Four rotating frames signal activity, advanced by the
  existing ~1 Hz tick; separate glyphs cover armed, paused/media-absent and
  warning.
- **Tray status line**, e.g.
  `Transferring tgdrive — 42/310 files · 1.2 GB of 4.7 GB · 104 files left, 53.1 GB`.
  The tail is read from the journal every time a status is asked for, never
  remembered — a stored copy went stale between claimed batches and left the
  count unmoved for hours while completed files were dropping out of the
  Pending list beside it. It is the queue *behind* the file in flight, which
  the other numbers say nothing about: `1.2 GB of 4.7 GB` describes one object, and a folder pulling
  53 GB showed a line like it for two days without ever suggesting how much was
  left. Counted from the journal, never estimated — a remaining *time* on a link
  whose throughput varies by an order of magnitude is a guess dressed as a fact.
- **In-app**: a progress meter, the same line, and — while a transfer is running
  — the rate and then the repository-relative path of the file being moved, on
  one row under the bar. The figures lead because they are the fixed-width half
  and the half that changes every tick; the path truncates into what is left.
  The rate sits in a box reserved for the widest figure the formatter can
  produce (`999 bytes/s`) and is right-aligned inside it, so `2 kB/s` and
  `294.8 kB/s` leave everything after them in the same place; the box is held
  open, and stands empty, when there is no rate to show. The path rides the streamed progress rather than the line: that
  string is the tray's too, and a path four folders deep does not belong in a
  menu item. A queue that predates the name is filled in from the index on the
  next drain, once per folder per run, because naming otherwise happens only at
  enqueue and an upgrade mid-backlog would never reach that moment again.
- **In-app**: a sticky amber warning banner. Warnings that need a decision get
  an inline action button.
- **Notifications** fire exactly once per warning onset.
- **Never a toast** for connectivity or any other persistent condition.

Progress is reported in bytes where a total is known, because a file-counted bar
sits at 50% for ten minutes when one of the two files is a 4 GB video.

### Watching is not a claim that the server was just checked

`Watching` describes the folder's operating state, not its replication proof.
When no active phase, stopped condition or waiting work takes precedence, the
status line compares the local history with `origin/<branch>`:

- **Local history matches the last known remote** means the two commit IDs
  match. It does not prove the server has not moved since the last fetch.
- **Behind** means the last-known remote contains commits not yet applied here.
- **Ahead** means this clone contains commits absent from that last-known tip.
- **Diverged** means neither tip includes the other.
- **Remote comparison unknown** means the references or history cannot be
  compared reliably. Missing information is never treated as equality.

This read-only comparison inspects local Git references and, on a cold pair,
their commit graph. It neither contacts the server nor walks the folder's
files. Ahead/behind walks advance from both tips together; proving divergence
can require reading both complete histories. A cold walk uses the history
reader's 4 MiB object-cache budget, and subsequent reads reuse the verdict
while the reference pair and profile identity remain unchanged. An external
commit or fetch invalidates that verdict. A Worktree lane compares its own
working branch and tracking ref, not the base branch. Paused or absent-media
profiles do not probe the repository for this optional observation.

The right-hand tip is the local remote-tracking reference. If a transport has
not refreshed it after a successful push, the comparison can still say
**Ahead** until a later fetch updates that reference; it is not a claim that
the push failed or that those commits are definitely missing from the server.
`lastSyncMs` is not used
as a remote-check timestamp: a successful local or LFS operation is not evidence
that the remote branch was checked. Matching histories also does not verify
materialized LFS content; use the verification tools in §8 for that.

The Pending list says **No pending files reported** when it has no rows.
That is a statement about the list, not proof that local and remote histories
match. The fetch, watcher and scan schedules in §21 are unchanged by these
status semantics; opening the view does not force a remote check.

A Pending scan owns only its own temporary progress. While it runs, it may
report `Scanning` and measured counts; a real sync phase or a stopped state
(`Offline`, `Paused`, `Needs attention`, disconnected drive) takes precedence.
Completion, failure or cancellation retires that scan's progress without
clearing another operation. Streamed counters, paths and rates refine only an
active matching phase, so an old completed scan cannot become a new transfer's
100% bar.

### The Pending list runs in both directions

`git status` and the completeness gate see only what this machine changed, so
until 0.8.14 the Pending list meant "not synced yet, **outbound**" while saying
"not synced yet". A folder pulling 53 GB listed nothing at all: its 106 queued
objects lived in the journal, which that list never read.

Queued LFS downloads now appear with the reason `incoming`, carrying the size —
the one fact worth knowing about an object that has not arrived, since a queue
of 106 is two minutes or four days depending on it. Names come from the same
`label` the transfer line uses, so a queue that predates them is filled in from
the index on the next drain; an object queued for a path since deleted cannot be
named and says so rather than being dropped, because a list that disagrees with
the count in the status line is worse than an ugly row.

Uploads are deliberately not listed: the path an upload carries is already
reported by `git status` as a local change, and one fact wearing two hats reads
as two.

**The list refreshes every five seconds; the full walk behind it does not.** A
poll re-reads every mirrored folder, but a folder's whole-tree status walk is
floored at **one a minute**, measured from when the last walk *finished* rather
than from when a poll started it — so a folder whose walk takes eight seconds is
not walked again until a minute after that. The walk is what finds **untracked**
files and what re-checks paths the watcher never saw; everything else on the
list — the settling rows, the incoming queue, the repair backlog — is assembled
without it and moves at the poll's own five seconds. The visible cost is that a
file created while keeper was not watching can take up to a minute to appear,
and nothing else changes. The floor exists because the walk is not free: on a
155 625-entry folder on a USB volume the unfloored poll walked the whole tree
every ten to thirty seconds all day, and an `lstat` of every tracked path is the
single most expensive thing keeper does. A folder that is **paused**, or whose
first copy never finished, is not walked for this list at all — the first
because nothing about it is going to be committed, the second because the walk
would report every tracked path as deleted, which two integers already say.

Nothing about syncing is paced by that floor: the commit leg has its own cadence
and never consults this one.

Each row leads with one glyph answering two questions, because a row has space
for one: the arrow's **direction** says which way the file is travelling, and
whether it is **circled** says whether the far end already holds something. A
bare arrow is content nobody has yet; a circled one is a second version of
something that does. All four combinations exist. An inbound update is invisible in the repository —
a download is queued only for a path whose worktree holds pointer text, and that
is true of a new file and a new version alike — so it is read from keeper's own
record of what it has materialized here, written when content lands. A file
added upstream a week ago and never fetched is **new** to this machine however
old it is there, which is the question the mark answers.

The reason is no longer written out beside each path. It is the row's accessible
description, which is where it was useful; the right-hand column carries the
size instead, on **every** row — outbound sizes are measured off the worktree,
inbound ones are what the object announced. A list where only half the rows had
a figure read as two lists.

The row a transfer is on right now is marked, by name as well as by shade: a
background colour is nothing to a screen reader. Only that row — a row that is
merely next is not marked, because "in flight" is a fact and "about to be" is a
guess about a queue that reorders. It is also moved to the top, because a mark
below the fold of an eighty-row list is not a mark; nothing else changes place.

A deleted path carries a size like every other row. It cannot be stat'd — that
is what deleted means — so the figure comes from the index: what the pointer
names for an LFS entry, and the blob's own header length for an ordinary one.
Neither reads content.

### One object, one unit — including while it runs

`enqueue_unique` deduplicates against work that is queued. It used to ignore
work that is **running**, which is right for a push — that publishes whatever
the worktree holds when it runs, so a change made after it started needs its own
unit — and wrong for a transfer, which is content-addressed: the same oid names
the same immutable bytes.

The cost was invisible until the queue tail printed a total: a folder pulling
53 GB held **106 queued units for 95 distinct objects**, every duplicate a
running object re-queued by the next scan. The visible symptom is a queue that
never shrinks; the expensive one is the same bytes fetched twice.

Transfers now treat a running unit as cover, and recovery collapses the pairs
that already exist — while one half is `running` the pair is invisible, and the
moment startup returns it to `pending` there are two identical rows.

### Sync marks never hold up a listing

The Files view decorates each row with how far that path got toward the remote,
which comes from the same `pending` answer §12 describes — a whole-worktree
`git status` plus an untracked expansion that `lstat`s every candidate. The
listing used to **wait** for it before naming a single entry, and the pane's
refresh asked for it once per open directory: ten expanded folders, ten walks of
the same tree at the same moment. On a folder of tens of thousands of files on a
drive already saturated by its own transfers, that is minutes of an empty pane.

The walk is now bounded (3 s) and shared: one at a time per folder, its answer
reused for a few seconds, and — because the walk is spawned rather than awaited
in place — an answer that outruns the budget still lands, ready for the next
listing. A folder with no answer yet says so; it never reports its rows as
clean, which is the one wrong thing a fast listing could have done.

### The Sync view's Activity list

Each folder's card lists the files it recently carried, newest first. Every row
says two separate things, one at each end: a glyph for what happened on this disk
(added, changed, deleted, conflict copy) and a glyph for how far it got toward
the remote.

| delivery | meaning |
|---|---|
| reached the remote | the work that had to deliver it finished |
| on its way | queued, running, or waiting on a condition — a held push (§8) is this |
| failed, still retrying | it failed and keeper is still trying; no button, because nothing has stopped |
| stopped retrying | keeper gave up; the row offers **Retry** |

A row with anything recorded against it opens a popover naming the file and
quoting the engine's message verbatim, so *why* a file has not arrived is
answerable where the file is. The Problems section further down remains the
inventory of stopped work — it is the only surface for failures that belong to no
single file, such as a fetch or a pull request — but it reports the unit of work
and never the path, which is why the reason now also lives on the row.

A file with no delivery glyph at all is one no unit of work is accountable for: a
row recorded before this column existed, or a conflict copy a merge just wrote,
whose publication belongs to a commit that does not exist yet. Absence there is a
deliberate answer, not a gap.

### What `keeper-syncd status` reads, and when it is allowed to change

The tray and the window poll a snapshot the running engine keeps in memory. A
separate process — `keeper-syncd status`, or the app at its next launch — has no
snapshot and reads three columns of the profile row in `sync.db` instead:

| column | what it says | written by |
|---|---|---|
| `state` | the last state word the engine observed | `persist_state`, from its callers: `set_state` (every explicit change — a failure's arm, a phase's end), `note_unit_succeeded` (the success that takes `offline` or `needsAttention` off), and the pass end's `settle_and_persist` and the queue refresh's `Syncing → settled` edge, each of which writes only when the word moved |
| `last_error` | the sentence beside the folder, or `NULL` | the failures that stop a folder, and the success that retires them |
| `updated_ms` | the engine's clock at the last write of `json`, `state` or `last_error` | both of the above, and a profile edit — every writer of the row except the one-shot migrations, which observe nothing |

The two columns are written by two separate writers on purpose: a folder can go
`syncing → watching` a hundred times while one error stands, and a state write
that also cleared the error would erase the reason on the very next tick.
`updated_ms` moves on both, which is the only way to tell a row written a second
ago from one the last run left behind in August — the state word alone reads the
same either way.

**`offline` stands until a unit reaches the remote.** A network failure puts
the folder into the engine's sticky offline set, and what takes it out is a
leg of work that actually round-tripped — a fetch that came back, a push that
pushed, a transfer that moved bytes, a clone that landed. Nothing else counts:
not a pass that committed nothing, not a queue that emptied because the failed
unit is waiting out its backoff, not the supervisor's tick having run, not a
pass that reached its end without a round trip, and not a unit that completed
without one — a push with nothing to send, a checkout that adopted the folder
in place, a transfer whose object was already in the store, a folder with
large-file support off. Each of those completes without asking the remote a
thing, and each used to empty the set. (Each still retires the folder's own
sentence, because the work the sentence names is done — a checkout that
finishes the copy an earlier run left half-made retires "this folder's first
copy never finished" whether it cloned or restored from the commits already
here.) The word a finished pass writes is the
state that is *still true* of the folder, and a profile still in the offline
set, or still carrying an error, outranks the pass's "I am done"; only
`paused` outranks the set, because it is a setting rather than an observation.
On hesperia, before this rule, one folder read `watching` through 1 044
consecutive push failures: every pass end wrote the word unconditionally, and
the pass end also declared the remote reachable — a pull-only pass whose fetch
was fine drained an upload unit that failed on the network, the drain absorbed
that failure into the journal's backoff, and the end of the same pass emptied
the offline set and logged `sync reachable again`, thirteen times. A pass now
knows what its legs proved: a round trip that came back, none at all, or a
drained unit's failure — and only the first earns the reset. When the unit that
does succeed publishes no phase (a push with nothing to send is not one of
them; a fetch on the supervisor's tick is), the success itself moves the word
to `watching` and writes the row, because nothing else would.

The set has one other exit: a failure the remote *answered with*. A refused
credential, a 403, a quota, a rejected push, history the remote holds and this
copy does not, bytes that did not verify — each is a round trip that came
back, and the sticky set is about a remote that cannot be reached. Such a
failure leaves the set (logging the same `sync reachable again`, because it is
the same edge) and lets the `needsAttention` the folder just earned stand,
rather than a stale `offline` outranking it at the pass end. A failure the
remote did not answer — a local file that would not open, a push held because
its large files have not landed — is not an exit: the held push in particular
is raised on every pass of exactly the folder whose uploads are failing, and
reading it as "reachable" would take that folder out of `offline` on each pass
and put it back on the next upload.

**An error survives a restart until then.** A fresh process seeds its snapshot
from the row — `last_error` as well as `state` — so an error a previous run left
behind is shown by `keeper-syncd status` and by the app on launch, and is retired
by the first unit that succeeds in the new run, in memory and in the row, exactly
like an error raised in this run. It is retired by nothing else: not by time,
not by a restart, not by a pass that moved nothing. Before this the
snapshot was seeded from `state` alone, and a folder whose first copy had long
since finished carried "this folder's first copy never finished" for nine days.

What a fresh process believes from the row, in order:

- **Any `last_error` seeds `needsAttention`, whatever the word.** The sentence
  is what a person reads, and a row written before this rule can carry one
  under `watching` — every pass end used to write that word over a standing
  error — so the word is the less trustworthy of the two.
- A persisted `needsAttention` or `mediaAbsent` keeps its word, because both
  describe a condition a human has to change.
- A persisted `offline` is believed while its `updated_ms` is younger than the
  retry backoff's ceiling plus the longest single attempt (10 min + 10 min =
  20 min, derived from those two numbers rather than written down), and seeds
  `idle` beyond that. `keeper-syncd status` is a fresh process too, and a
  daemon that is still failing re-stamps the row on every attempt: a young
  `offline` is a live one, and printing `idle` beside it was the lie this rule
  ends. The window is the cap *plus* an attempt because a daemon whose unit
  has backed off to the cap stamps the row once per cap, and the attempt that
  does the stamping can itself run to its deadline first — a window equal to
  the cap alone had `status` printing `idle` in the gap between two stamps. A
  row older than that is an observation nothing has confirmed since, and
  whether the remote answers now is a question for this run's first attempt; a
  row stamped in the future is not believed either. The word is seeded, the
  sticky set is not — that set is "as far as *this* log has been told", and a
  remote that is still down gets its `sync offline` line in this run's log
  too.
- `syncing` never: nothing is syncing yet. Everything else seeds `idle`.

---

## 13. `keeper-syncd` — the standalone daemon

The same engine with no application installed. Linux-first, depends on neither
Tauri nor matrix-sdk.

**App and daemon display names (R607-16, Info).** The app's **This device's name** override
controls its own sync identity's commit label, visible read-only as **Name in commits**.
`keeper-syncd` uses its independent OS-host-derived identity in its own XDG data directory;
changing the app name does not rename or configure that daemon. The same machine can therefore
write app commits labelled `kalypso` and daemon commits labelled `hesperia`. Cross-process
display-label convergence is not promised by this change. Neither the daemon's stable OS host
nor the app credential's immutable T4 identity changes. No daemon configuration or deployment
cutover is included.


```
keeper-syncd init                 # write a documented example config
keeper-syncd add ...              # register a profile
keeper-syncd list                 # profiles and their state
keeper-syncd status [--json]      # current status
keeper-syncd sync [--once]        # sync now
keeper-syncd watch                # the daemon entry point
keeper-syncd pause <id> | resume <id>
keeper-syncd verify [id]          # re-verify stored content
keeper-syncd ls-files [id]        # LFS paths: virtual, materialized or absent
keeper-syncd materialize <id> <path>  # fetch one virtual path's content
keeper-syncd dehydrate <id> <path>    # release one path's content again
keeper-syncd pin <id> <path>          # keep one path's content, whatever the sweep says
keeper-syncd unpin <id> <path>        # withdraw that instruction again
keeper-syncd tasks list | status <task> | run <task>   # scheduled housekeeping (§14)
keeper-syncd tasks set <task> [flags] | enable <task> | disable <task> | forget <task>
keeper-syncd doctor               # diagnose the environment
keeper-syncd logs
```

`ls-files` answers "what does this clone actually hold" for LFS-tracked paths.

**The printed row and the `--json` document do not carry the same fields**, and
the difference matters if you are reading one and scripting the other. The
printed form is a count line followed by one row per path, and a row is four
columns — the state, the size, the path, and the object id — with `[pinned]`
after it when the path is pinned:

```
tgdrive: 2 LFS path(s) — 1 virtual, 1 materialized, 0 absent
  materialized     4.0 MB  40-media/clip.mp4  3f79bb7b435b05321651daefd374cdc681dc06faa65e374e38337b88ca046dea
  virtual        128.0 MB  scans/2019/box-7.tiff  9b2c1f04a7e5d3018f6b24cc90ae71d5386f0b4e2c7a915d68f3410b7d33ae10  [pinned]
```

The object id is printed **in full** rather than abbreviated: it is the handle
`verify`, the store and every later verb take, and a prefix somebody has to
expand by hand is not a handle. Every row's size and object id are the ones the
**pointer** names — never the ~130 bytes of pointer text a virtual path occupies
on disk.

A **modification time**, and what the ledger recorded about a path once it has
been materialized, exist only under `--json`: they are `mtimeMs`,
`materializedAtMs`, `lastUsedMs` and `syncedAtMs`, and no `keeper-syncd ls-files`
invocation without `--json` prints any of them. (This paragraph used to claim the
printed row carried a modification time. It never has.)

The global `--json` flag makes the output a stable document whose field names are
the contract. The byte count on a listing row is `sizeBytes`, and it is a
**number for every row**, `virtual`, `materialized` and `absent` alike: the
pointer is the source in all three cases, so there is no state in which it can be
`null`.

**One document, two spellings of "byte count", deliberately named here so you do
not find out by reading a `null`.** A listing row spells it `sizeBytes`; a
`remote.missing[]` entry — and a `repair.unrecoverable[]` entry beside it —
spells it `size`. Both kinds of record carry a `path`, so a consumer that walks
every object with a `path` key and reads `.size` gets a number for half of them
and `null` for the other half. This is not confined to `ls-files --remote --json`:
`verify --json` nests the same audit under each folder's `remote` key, so the
asymmetry is in that document too. Renaming either field would break a published
contract, so it stays and is documented rather than quietly corrected — read
`sizeBytes` on a listing row and `size` on an audit entry.

Remote presence is **absent unless you ask**: `--remote` adds the same batch
round trip `verify --remote` makes, because whether the server holds an object
cannot be known without asking it, and a listing that implied it did would be
guessing about the one thing worth being sure of.

**A present `remote` key does not prove a server was asked, and this matters if
you are monitoring.** `remote.missing == []` means *nothing keeper could ask
reported this object missing* — not *the server confirmed every object*. Three
folders produce a fully-formed, intact-looking audit with no round trip at all:
one whose `lfsMode` is `disabled`, one with no LFS-tracked pointers, and one whose
remote is a filesystem path with no `.lfsconfig` naming a server — for which there
is no server in the picture at all, and the peer's own `verify` is the answer. All
three are by design (see §8's division of labour and §9's note on the
filesystem-remote shortcut), and all three mean a wrapper reading an empty
`missing` list as "every object is safely on a server" is wrong about exactly the
folders where it would most like to be right.

**No field distinguishes them, and `checked` is not that field.** The first two
cases report `checked: 0`, which looks like the discriminator until you meet the
third: a filesystem remote counts every tracked path into `checked` and then
returns without asking anything. So a monitor that needs "a server said yes" has
to know the folder's `lfsMode` and the shape of its `remoteUrl`, both of which
`keeper-syncd list --json` reports on the profile row (the human `list` line
carries the remote but not the mode). Recorded rather than papered over: adding a
flag would change a published `--json` contract.

`materialize` is the verb that asks for one of those paths by name. If this
machine already holds the object it is published straight into the worktree and
the line says `materialized`; if the worktree already had the content the line
says `already materialized` and nothing is written; if the object is not here the
transfer is queued **and this command performs it before returning**, then
reports `materialized`. So a plain `keeper-syncd materialize` on a host with no
daemon anywhere still leaves the content on disk — which is what makes it usable
from a cron entry or a script, the same caller `sync --once` exists for. A run
that reports `materialized` is a run whose bytes are on disk, and its `--json`
document carries **no `unitId`**: the field names the row that *will* deliver
the content, and after a successful fetch there is no such row.

It waits for **your** transfer and nothing else. The wait ends the moment the
journal row for the object you asked for is settled, so a request for one small
file does not ride along behind the rest of a folder's download backlog; a queue
making no progress at all also ends it, so a transfer that genuinely cannot land
stops instead of spinning. And only transfers are performed — this verb never
commits, merges, pushes or opens a pull request on the way to fetching a file,
however much of that is sitting ready in the folder's queue.

A run that did not deliver **exits non-zero** and prints no materialization
document, so under `--json` stdout carries exactly one document per invocation:
the materialization, or the failure envelope. The sentence says which of four
things happened to the transfer, because they are not the same problem: another
keeper process is performing it right now (ask again shortly — nothing is
wrong); it will be retried, with the last recorded failure quoted; keeper has
**given up** on it, with the reason, and asking again queues a fresh attempt —
no `watch` daemon will ever pick a parked row up; or it finished and the content
is somehow not on disk, which asking again fixes.

Asking twice returns the same unit rather than queueing a second download of the
same bytes; a requested unit is claimed ahead of background work in the same
tick, though never as the *whole* tick, so the push that backs up your local
edits still runs. Two paths committed with identical content share one download,
and a request publishes every one of them.

The **app's** door is deliberately the other shape: it queues, returns
immediately and lets the app's own engine — which is the supervisor — deliver on
its next tick, because a UI must not block on a four-gigabyte transfer. One
engine function per shape, and no policy in either caller.

A path whose bytes on disk are neither the committed pointer nor the content it
names is **refused by name** and left exactly as it is: keeper does not
overwrite a local modification, and it will not write content back over a file
you deleted. It also refuses a **paused** folder (keeper writes nothing into
one), a folder with LFS turned off, a path outside the folder's `subpaths`, and
a subpath that leaves the folder — including through a symlink. Exit code `1`
with the reason on stderr; exit `1` too when the folder is busy syncing, so a
script can tell "you have the file" from "ask again".

`dehydrate` is `materialize` pointing the other way: it removes one path's
content and leaves the pointer the folder committed, byte for byte. The line
says `released` with the bytes this machine **no longer holds** — which is not
always the size of the file. A release is a `rename(2)`, and `rename(2)` replaces
one directory entry: a file with more than one hard link still has its content on
disk under the other name, so nothing was reclaimed and the figure is `0 B`
(`sizeBytes: 0` under `--json`). That is a real, successful release — the pointer
IS at that path afterwards — and the log line names the link count. On a platform
with no hard-link count the figure is the pointer's size.

It is the one verb here that can
destroy data, so it refuses before it writes anything — the folder **keeps
every object it holds**, which is what a folder does unless you set it to keep
pointers only, and a release there would be undone on the next pass; the file
is **not the content this folder committed** (decided by hashing it, not by
comparing timestamps, so a same-length edit cannot slip through); something has
it **open**, or this machine **cannot tell** whether anything has; nothing has
confirmed the **server can serve the object**, which is asked per object at the
moment of the deletion and where every failure to ask — unreachable, refused,
invisible repository — is also a refusal; the path is **pinned**; or it was
**already a pointer**, which is not a failure and exits `0` (`--json` says
`alreadyPointer`, with no `oid` and no `sizeBytes`). Every other refusal exits
`1` and changes nothing on disk. The release is a rename, so a program already
reading the file finishes reading it.

**The profile selector is not a refusal, and does not exit `1`.** A first
argument that names no folder, or that names two folders sharing one name, is a
configuration error and exits **`2`** — before any of the gates above is
consulted, and on `materialize`, `dehydrate`, `pin` and `unpin` alike. So a
script that reads `1` as "keeper declined" and anything non-zero as "keeper
declined" will read a typo'd folder name as a refusal unless it separates the
two. An id always resolves to exactly one folder (it is the profile row's
primary key), so `2` from an existing folder means two of your folders share a
name and you should name the one you mean by its id.

Once the content is gone the release **succeeded**, even if keeper could not
finish writing down that it happened: a locked database or a busy `.git` is
logged and the release still reports `released` and exits `0`. Calling a
completed deletion a failure would be the one thing this contract cannot
afford. Nothing is lost for good either — the note is rewritten the next time
that path's content lands, and an index entry left stale is repaired by asking
to release the path again.

**On Linux it goes through; on macOS and Windows it still refuses**, and that
split is deliberate rather than broken. Linux publishes every process's open
descriptors in a directory keeper can read, so keeper asks the kernel by inode
identity and gets a real answer — see "What a release refuses to do" above for
what *closed* claims there and the one narrowing it carries. macOS and Windows
give keeper no way to ask the question without racing, and guessing is the one
guess that deletes somebody's only copy, so the answer there is "cannot tell"
and the release declines.

### Letting go on its own: `releaseTtlMs`, `pin` and `unpin`

`dehydrate` releases one path because you asked. The **release sweep** releases
content whose retention window has run out, without anybody asking, and it runs
every one of the refusals above unchanged — the same hash of the actual bytes,
the same per-object question to the server taken at the moment of the deletion,
the same fail-closed answer when this machine cannot tell whether a file is
open. It is not a privileged caller, so **it releases where `dehydrate` releases
and refuses where `dehydrate` refuses**, for the same reasons.

Which clock applies to a path is decided by where its content came from, and it
is recorded rather than guessed:

* Content that **arrived from the remote** is measured from the last time
  keeper served it — an open, a text or document read, an export, the start of
  a media stream — falling back to when it landed if it has never been read
  through keeper. keeper's own timestamp, never the filesystem's `atime`, which
  on a `relatime` mount is a day stale and on a `noatime` mount never moves.
* Content **this machine created or modified** is measured from the instant the
  remote was observed holding it, and is **never eligible at any age until
  then**. A file you wrote that has not reached the server exists on one
  machine, and no window makes deleting it acceptable. Editing a confirmed file
  puts it back in that state, because the new bytes are not the ones the server
  agreed to.

`releaseTtlMs` is the window, per profile and settable in a folder's own
`.keeper/keeper.toml` (how long a repository's content may stay is a fact about
the repository, and the app and the daemon share no profile store). It defaults
to **24 hours**. **`0` disables releasing entirely** — the `lfs.pruneoffsetdays`
convention — and it disables it before any window is armed, so turning the sweep
back on later starts a fresh window rather than firing on the next sync. A
non-zero value under a minute, or one over ten years, is **refused at startup**
with the value and the reason named, rather than clamped: this knob never
existed before, so every out-of-range number is one somebody typed. And if a
folder's own `.keeper/keeper.toml` cannot be read at all, the sweep declines for
that folder rather than falling back to the 24-hour default — an operator whose
committed `releaseTtlMs = 0` stops applying because of a typo somewhere else in
that file must not discover it as deletions.

**The automatic sweep never runs on a timer.** Nothing in the engine schedules
it — no schedule, no thread, no in-process timer: it rides the first successful
sync after the window expires, which
is also the moment keeper has just proved it can reach the remote it would have
to fetch the content back from. A folder that is paused, or that simply never
syncs, never releases anything. Neither does the **first** sync of a folder
keeper has not swept before — one freshly added, one just resumed, or one whose
daemon has only just restarted: that pass arms the window and releases nothing,
so a full interval always separates keeper first considering a folder from its
first deletion. A scan is a read and may run at once; this pass deletes. Each
pass is bounded — a few dozen paths and a gigabyte of hashing — and the
remainder waits for the next one: a pass resumes where the last one stopped
rather than restarting at the top of the folder, so a handful of paths that
refuse every time cannot hide everything behind them. Like `lfsPruneLocal`, it
can never fail a sync: a refusal is the expected answer for most candidates and
an error is logged and dropped.

`pin <id> <path>` is the absolute floor. A pinned path is never released, at any
age, by the sweep or by `dehydrate`, and the instruction is checked again
immediately before the deletion. It writes one fact and touches no file, so you
can pin a path before its content is here; it does refuse a path this folder
does not track as an LFS path, so a pin is never recorded where nothing will
consult it. `unpin` withdraws it and disturbs neither clock, so the path is due
whenever it would have been due had it never been pinned. `--json` for both is
exactly `profileId`, `profile`, `path`, `pinned`.

`materialize <id> <path> --for <duration>` is the third way a path's release
time is decided, between the folder's window and the pin: it records an instant
on that one path, which then stands in for `releaseTtlMs` in both directions
while the pin and the unconfirmed-authorship refusal both still outrank it. §9's
"Two release clocks, and which one applies" is the authority for how the three
compose, including what a `releaseTtlMs` of `0` does to a named deadline; this
section only notes that the sweep reading it is the same sweep, running the same
refusals.

Releasing on a schedule you choose, or from a button, is a `release` **task**
(§14): its three modes are `off`, `manual` and `scheduled`, `manual` is what
takes the sweep off the sync edge entirely, and with no release task stored
nothing above changes. No stored timestamp authorizes a deletion here either —
it only decides which paths are worth asking about.

Paths follow XDG: `$XDG_CONFIG_HOME/keeper-sync/config.toml`,
`$XDG_DATA_HOME/keeper-sync/sync.db`, `$XDG_STATE_HOME/keeper-sync/`.

Configuration is TOML mapping one-to-one onto a profile, so a profile moves
between the app and the daemon by copying a table. **Unknown keys are an
error** — silently ignoring a typo is how someone ends up believing sync is
configured when it is not.

Secrets come from an environment variable or a per-key file under the config
directory. A secret file that is group- or world-readable is **refused**, not
warned about. Secrets are never written to the config, the database, a log, or
a commit.

Install the user service from `packaging/keeper-syncd.service`.
`SIGTERM` performs a bounded graceful finalize: an in-flight push aborts
resumably rather than being killed mid-write. `packaging/` also holds
`keeper-syncd-tasks@.service` and `keeper-syncd-tasks@.timer`, the pair that puts
one task on a schedule with no daemon and no app running at all — see §14.

Exit codes: `0` success, `1` operational failure, `2` configuration error,
`3` missing prerequisite (no usable git), and `4` the work did not run and that
is not a failure. `4` comes only from `tasks run` (§14); no other verb can
produce it, so nothing that already reads `$?` changes.

### Installing, and keeping it current

Releases carry a prebuilt binary per target, so a server does not need a Rust
toolchain:

```
keeper-syncd-x86_64-unknown-linux-gnu          # + .sha256
keeper-syncd-aarch64-apple-darwin              # + .sha256
```

```
curl -fLO https://github.com/tgorka/keeper/releases/latest/download/keeper-syncd-x86_64-unknown-linux-gnu
curl -fLO https://github.com/tgorka/keeper/releases/latest/download/keeper-syncd-x86_64-unknown-linux-gnu.sha256
sha256sum -c keeper-syncd-x86_64-unknown-linux-gnu.sha256
install -m 0755 keeper-syncd-x86_64-unknown-linux-gnu ~/.local/bin/keeper-syncd
```

After that the daemon updates itself on request:

```
keeper-syncd update --check    # report what is available, change nothing
keeper-syncd update            # download, verify the checksum, replace the binary
```

`doctor` also reports an available version, as a **warning that never fails the
run** — a machine that could not reach GitHub is not a machine that is out of
date, and saying otherwise would make `doctor` lie in exactly the situation
where you need it to be honest.

**It never installs by itself.** The daemon holds a durable journal and can be
mid-push at any moment; swapping its binary on a timer is how a routine release
becomes a corrupted transfer. The install is also not a restart: the file is
replaced through a rename, and the running process keeps its old inode until
you restart it. `update` says so rather than leaving you to assume.

Integrity is a **checksum, not a signature**. The download is hashed while it
streams and refused on mismatch, so a truncated or substituted asset never
reaches disk — but that authenticates the transfer, not the publisher. The
desktop app's updater verifies a minisign signature and is the stronger of the
two. If you need publisher authentication on a server, build from source or
verify the release yourself.

If the release for your platform is missing, `update` says which asset it looked
for instead of failing vaguely; only `linux-x86_64` and `macos-aarch64` are
published today.

---

## 14. Tasks — named work with a schedule and a memory

A **task** is a piece of keeper's own housekeeping with a name, a schedule, and
a record of what happened. That last part is the reason it exists: periodicity
was never the missing piece — both hosts have run a 1 Hz tick with due-gates on
it for a long time, and `sync --once` has always been the documented `cron`
entry point — but nothing *remembered*. There was no name to ask about, no next
due time, and no last outcome, so no surface could honestly tell you whether
housekeeping had run. Non-execution of housekeeping is invisible by nature, and
that is what a task closes.

Every run is written down: when it started, when it finished, on which host, how
it ended, and one line of detail. The history is capped at **50 runs per task**
by the store itself, the same discipline the activity log follows, so a schedule
doing its job cannot grow `sync.db`. Unlike the activity log, which is
explicitly not a source of truth, this record **is** the answer to "when did
this last run, and what happened".

### The kinds, and the one that will never exist

A task's `kind` is one of keeper's own verbs, never a shell string:

| kind | what one run does |
| --- | --- |
| `sync` | one full sync pass over the named folder, or over every enabled folder when the task is host-wide — the same `sync --once` body, taking the same per-folder reservation |
| `release` | one release sweep over the named folder, or over every enabled folder — the same body §9 describes, with every one of its refusals |
| `verify` | one verification pass over the named folder, or over every enabled folder — the same body `keeper-syncd verify` runs, reading only: no worktree file is written, no object is added to the store, and no network is asked |
| `gc` | one `git gc --quiet` over the named folder's repository, or over every enabled folder — the shim verb AD-41 admitted and nothing then called. Runs in a quiet window: it takes the folder's reservation (no sync pass) and its walk claim (no status walk), and answers `busy` when either is held. Keeper seeds one per desktop folder (`gc-<id>`, `every 7d`, `run_now`) once; a deleted row stays deleted. A phone seeds none and refuses a hand-written one with its own sentence. The run's detail carries the loose-object count before and after. |
| `copy` | one verified local copy job between two absolute paths, using the last successful source mark with a configurable overlap; missing destinations are refilled by default, and deletion is an explicit option; no two-way relationship or journal |

A stored task of kind `bot` — the scheduled prompt the ⌘9 bots ran until Story 108.3a — is not
a kind this build knows. Opening `sync.db` removes each such row with its run history, names it
once in a WARN line, and the Tasks list shows one notice until it is dismissed
(`keeper-sync/src/db.rs:4858-4870`; UX-DR-E108-3).

`sync`, `release` and `verify` reuse the existing implementation rather than gaining a second one,
which is what makes "a task is not a privileged caller" true rather than
promised: a `release` task refuses exactly where `dehydrate` refuses, hashes the
actual bytes the same way, asks the server the same per-object question at the
moment of the deletion, and honours the pin, the per-file deadline and both
budgets.

A copy task stores native-picker paths verbatim and runs the same verified job
as **Copy files once**. `replace_existing` defaults to false.

**What a repeated copy copies: sources at or after its mark minus the lookback.**
Each successful run leaves a file in the task's ledger folder whose *name*
carries the newest source modification time that run covered (§21). The next
run subtracts `copy_lookback_ms` (five minutes by default) and includes files
exactly on that boundary. Three rules make the line trustworthy:

* a run that failed or only partly succeeded leaves a name that **does not**
  advance the mark, so the next run looks again at everything it did;
* the mark is the newest mtime the run *covered*, never the clock at the end of
  it — a file written while the walk was running is older than that clock, and a
  clock mark would put it behind the line and skip it forever;
  A run covering nothing markable writes an `idle` ledger entry stamped with
  its finish instant, but that entry never advances the mark. It remains an
  `ok` history row with an explanation; an idle run cannot hide a later edit.
* the name also carries a fingerprint of the task's configuration, so
  re-pointing a copy task at another source or destination makes every earlier
  mark inapplicable and the next pass a full one.

A file behind the adjusted mark is counted but not listed, unless its destination
is missing and `refresh_missing` is on (the default). With that option off,
only sources at or after the boundary are examined. A source whose mtime cannot
be read is examined rather than silently skipped. With no ledger, every pass
is full. The per-file log lists copied, overwritten, deleted, left-alone
(collisions) and failed files; identical files appear only in the summary count.
The ledger body starts with a machine-readable `keeper-run:` counts line.
Each run also leaves its copy log in the destination. This is a schedule over
independent jobs, not date-filtered git sync.

There is no typed date window. `modified_after_ms`/`modified_before_ms` and the
`--modified-after-ms`/`--modified-before-ms` flags were removed in epic 74
(AD-256 rescinding AD-245): a date a person maintains answers "what did I ask
for", while the question a repeated copy actually has is "what has not been
copied yet", and only keeper can answer that.

The CLI accepts `tasks set <id> --kind copy --copy-source <absolute-path>
--copy-destination <absolute-path>`, with optional `--replace-existing true`.

Copy tasks run on **keeper-syncd as well as the app**. Every copy option is
available on the daemon:

```sh
keeper-syncd tasks set backup --kind copy --copy-source /source \
  --copy-destination /archive --replace-existing true \
  --prune-destination true --no-refresh-missing --copy-lookback 1h
```

- `--prune-destination true` removes regular destination files whose source is
  gone, after the copy pass. Default `false` removes nothing. Symlinks,
  non-empty directories and keeper's own copy logs are never pruned.
  Saving and running both refuse pruning when the source is not a directory,
  the destination contains the source, or the destination is at or above any
  sync profile root or task ledger root. Keeper resolves filesystem aliases
  before comparing paths and refuses a path it cannot resolve safely.
- `--no-refresh-missing` leaves missing destinations alone when their source
  is behind the mark. `--refresh-missing` restores the default repair behavior.
- `--copy-lookback` accepts `5m`, `1h`, or plain milliseconds (`300000`).
  Zero is allowed; negative values and values beyond one year are refused.
  `--no-copy-lookback` restores the default five minutes.
- Omitting any option on an update keeps the stored value. `tasks status`
  prints the deletion, repair and lookback choices.

`keeper-syncd tasks ledger` shows the resolved ledger root.
`keeper-syncd tasks ledger <SEL>` chooses a folder by id or unambiguous name;
`keeper-syncd tasks ledger --none` clears that choice. The app's machine-local
`tasks.ledger_vault` setting mirrors into the same engine selection. With no
choice, or with a choice that is gone, the engine uses the first flagged folder.
An explicitly chosen existing drive needs no tasks key: its subfolder defaults
to `tasks`, so the very next copy run writes a log even before any folder file
has been written. Settings shows the resolved path, its existence, the flag's
source and whether the folder file is editable.

Choosing a drive in Settings writes a minimal `[folder.tasks]` block into
`.keeper/keeper.toml`, creating it when absent. The subfolder is editable and
validated against the other folder roles. An unchanged value costs no write;
only keeper's marked block is replaced, with neighbouring bytes untouched.
Hand-written task keys and malformed TOML are not rewritten. A write failure
returns a sentence, while the machine-local choice continues to produce run
logs using the resolved default when no tasks key exists. Clearing the choice
does not remove the drive's flag or any log. The folder form also offers the
tasks role; Files marks its configured folder, never a folder merely named
`tasks`.

The picker also lists each held Files drive with a notes or recordings role,
by its Files label (`tgdrive · main`). Choosing one stores the drive's id,
which travels as its `files:` reference (119.4-AC12); it has no task subfolder
and writes no folder file. Run ledgers still resolve through git sync folders
only, so Settings keeps showing the engine's folder and says the drive is the
choice, not where runs write.

The daemon honours the same database choice and reports `subfolderSource` in
its JSON. It does not read or write folder files; custom folder-file subfolders
still require the app's folder tier (DW-279).
Files stay under `<profile>/<tasks-subfolder>/<task-id>/<year>/`;
each task's `task.toml` records its configuration beside that history.

### The schedules offered on a desktop host

Keeper offers one host-wide Sync and Verify row, with a persisted marker per kind.
Deleting a proposal keeps it deleted across restarts; editing it keeps the
chosen schedule. A row already using the proposed id is never overwritten.

| row | proposed schedule | initially enabled | meaning |
| --- | --- | --- | --- |
| `sync-host` | `every 1h` | no | all enabled folders, at the live-watcher scan backstop (`LIVE_WATCH_BACKSTOP_MS`), not the remote poll's 5-minute eligibility floor |
| `verify-host` | `every 7d` | no | proposed weekly read-only verification of all enabled folders; verification has no existing paced rhythm |
| `gc-<id>` | `every 7d` | yes | the existing weekly repack, once per desktop folder |

The proposals are host-wide so they cannot shadow a user's host-wide schedule
through folder-tier precedence. For Sync,
within one tier the **most capable** mode wins (`scheduled`, then `manual`,
then `off`); a disabled row counts as `off`, so it cannot veto an enabled
scheduled sibling. Folder-specific rows still take precedence over host-wide
rows outright: a folder with only an off row keeps its poll even under a
host-wide scheduled task. Release keeps its separate least-permissive rule,
because disagreeing instructions about deletion must choose less deletion.

Disabled proposals do not run or arm a first window. Verification is not a
replacement for the scratch sweep: enabling it requests a separate read-only
verification body, not another driver for cleanup. The scratch/footprint sweep
stays daily (**24 hours**, `SWEEP_EVERY_MS`); the release/helper look remains
hourly. The read-only “Also paced by this host” rows remain scan, scratch sweep,
and optional notes cadence: nothing is migrated out of that projection.

`verify` is the one kind that takes **no per-folder reservation**, and that is
deliberate rather than an omission: it writes nothing, so there is no second
writer to serialize, and a check that stood aside whenever the host happened to
be syncing would report on the quiet folders and skip the busy ones. It follows
that a `verify` run never ends in `busy` — there is nothing for it to collide
with. It does the remote half no more than the verb does: `verify --remote` is
one batch round trip per object, and a nightly schedule over a folder with ten
thousand virtual paths is the last place that belongs.

A `verify` run that finds a bad path **fails**, and its detail names the first
one, because a schedule reporting `ok` about the one folder whose content is
damaged is the exact failure this chapter's opening paragraph is about. A folder
whose verify could not run at all — an unparseable `.keepervirtual` is the
ordinary way — is counted apart from a clean one and fails the run too: a check
that could not run is not a check that passed. A folder whose removable volume
is not attached is neither; it is `deferred`, and the window is retried rather
than consumed.

**A kind is a verb keeper already owns, and the vocabulary stays closed.** Not a
shell string, and not because a third kind was hard to add — the price of a
closed vocabulary is precisely that somebody has to write the arm, and that
price is the point. Every remote this machine talks to is disclosed in
`docs/egress.md`, which the release workflow diffs against the previous tag; a
user-supplied command could reach any host on the internet and that diff would
show nothing whatsoever. There is no task timeout either — only the one-hour
lease — and no capture of what a command printed. Running arbitrary commands
from a sync daemon is a different security posture and needs its own decision
with a stated threat model; until there is one, there is no way to write one.

**`update` is not a task kind and never will be.** There is no such value to
write, and a hand-written row naming one is skipped as an unreadable kind rather
than honoured. The reason is §13's: the daemon holds a durable journal and can
be mid-push at any moment, so swapping its binary unattended is how a routine
release becomes a corrupted transfer. A schedule that installs software is the
one thing this whole mechanism is built to refuse.

A kind cannot be changed on a stored task, either. The armed window and the
whole run history belong to the kind that made them, so `tasks set nightly --kind
release` on a `sync` task is refused by name — forget it and create it again.

### The schedule, and what happens to one keeper cannot read

Three forms, and nothing else:

| form | meaning |
| --- | --- |
| `0 3 * * *` | a **5-field cron** expression: minute, hour, day-of-month, month, day-of-week. Each field is a comma-separated list of `*`, a single number, a `low-high` range, or either of those with a `/step` — `*/15`, `1-5/2`. A step on a single number (`3/2`) is refused as a contradiction, and a range never wraps (`5-1` is a mistake, not "17:00 through 01:00"). `7` is a second spelling of Sunday. Local wall-clock time. |
| `@hourly` `@daily` `@weekly` | exactly `0 * * * *`, `0 0 * * *` and `0 0 * * 0`. They desugar to cron rather than to intervals on purpose: `@daily` as "24 hours after whenever it was armed" would drift a nightly sweep to whatever time the host last restarted, and nightly would stop meaning night. |
| `every 30m` `every 2h` `every 1d` | a plain interval. Units are `s`, `m`, `h`, `d`, and the long spellings (`minutes`, `hours`, `days`) work too. |

Two things about the cron half are worth knowing before you rely on them. The
day rule is **vixie's**, reproduced deliberately: when both day-of-month and
day-of-week are restricted, a date matching *either* one fires — and whether a
field counts as restricted is decided by its **first character**, so `*/2` is
unrestricted and `1-31` is not, even though the range selects every day. A
dialect that agreed with cron on the easy fields and diverged on the day rule
would be worse than one that never claimed the name. And month and weekday
**names** (`JAN`, `MON`) are deliberately absent: the grammar is small, and a
name nobody parses is worse than a refusal that says so.

`every <n>` measures from the **end of the previous run**, not from a fixed
origin. A task whose pass takes ninety seconds on `every 1m` therefore fires
about every two and a half minutes. That drift is the deliberate choice: a fixed
origin would make a task that overran come due the instant it finished, which
over a git repository is a worse answer.

**A schedule keeper cannot parse is refused when it is saved, with the
expression quoted.** Not coerced, not clamped, not accepted and quietly ignored
— refused at the write door, where the person who typed it is standing. Four
refusals:

- it is not one of the three forms above;
- it fires **more often than once a minute** — `every 30s` parses and is then
  refused by the floor, so you are told about the floor rather than about a unit
  keeper supposedly does not understand. Below a minute a scheduler spends more
  time waking than working;
- it fires **less often than once a year** — reachable only from `every`, where
  `every 100000000d` multiplies cleanly and arms a window in the year 275 000.
  Write a calendar pattern instead (`0 0 1 1 *`), which the cron half expresses
  exactly and is not subject to this ceiling;
- it **matches no instant at all** — `0 0 30 2 *` parses as five valid fields
  and names a date that does not exist.

Those last two matter more than they look. A schedule that parses to "never"
while its row reports itself enabled is precisely the invisible failure this
chapter exists to prevent, and it is the only failure mode a scheduler has that
nobody notices.

### The verbs

```
keeper-syncd tasks list                       # every task, its target, schedule and last run
keeper-syncd tasks status <task>              # one task and its recorded runs, newest first
keeper-syncd tasks run <task>                 # run one now, and exit with what happened
keeper-syncd tasks set <task> [flags]         # create one, or change one that exists
keeper-syncd tasks enable <task>...           # put one or more back in service
keeper-syncd tasks disable <task>...          # take them out of service, forgetting nothing
keeper-syncd tasks forget <task>...           # delete them and their whole run history
```

`list` is the only one that addresses no task. `status`, `run` and `set` act on
exactly one row; `enable`, `disable` and `forget` act on **as many as you name**,
and every one of them requires at least one — a missing selector is told rather
than read as "all of them", which for `run` and `forget` would be a fan-out
nobody asked for. A selector gets one of three answers, and they are three
different pieces of advice: a spelling keeper could never have stored (leading
or trailing whitespace, or empty) is quoted back; a well-formed id with no such
row lists what *is* stored; and a row this build cannot read says so with its
reason rather than claiming no match.

**In a batch every id answers for itself.** Each one gets its own line and its
own transaction, so a row another host rewrote while you were looking at the
listing is refused on its own and the ids beside it are still written. That is
`upsert_task`'s promise held per id — a refused write changes nothing, *that
row* — rather than an all-or-nothing batch that would also un-change the four
that worked. An id no row answers to is distinguished from a refusal in **how it
is reported** rather than in what it costs: it names no reason, because there is
none to give — a refusal is something to act on, and a row another host forgot
usually is not. It **still counts against the exit code**. The exit code is `2`
when any id did not go through — `missing` included — and `0` only when every id
you named was written or forgotten. A verb that acted on two of the three ids it
was given did not do what it was asked, and `tasks disable a b c` with `b`
already forgotten elsewhere therefore exits `2`.

`tasks set` takes six flags:

| flag | effect |
| --- | --- |
| `--kind sync\|release` | required to **create**; kept as stored on update, and refused if it names a different kind |
| `--profile <SEL>` | bind the task to one folder, by id or name |
| `--host-wide` | unbind it: the task belongs to the machine, not to one folder |
| `--schedule <EXPR>` | the expression above, validated here |
| `--no-schedule` | forget the schedule — `--schedule`'s inverse |
| `--mode off\|manual\|scheduled` | who may trigger it |

On update **every flag you omit keeps its stored value**, so changing a schedule
cannot unbind a folder by not mentioning it. The two clearing flags exist
because a knob you can set but never unset is a dead knob. On create, `--mode`
defaults to `scheduled` when you gave a `--schedule` and `manual` when you did
not — defaulting to `scheduled` unconditionally would make `tasks set nightly
--kind sync` fail at the write door for a reason the caller never mentioned.

`mode` and `enabled` answer different questions and both are read. **`mode` says
who may trigger the task** — `off` refuses everyone including an explicit
request, `manual` runs only when asked, `scheduled` is the only one that is ever
*due*. **`enabled` says whether the row is live at all**, and `tasks enable` /
`tasks disable` are the only things that write it: `tasks set` never touches it,
so a settings-shaped read-modify-write cannot silently un-pause a task somebody
paused. A disabled `scheduled` task keeps its schedule and resumes on it, and
bringing a task back into service arms its schedule **afresh** rather than firing
a window that fell into the past while it was out of service.

### Exit codes, which is what `tasks run` is for

`tasks run` exists to be called from a wrapper that branches on `$?`, so the
numbers are the contract:

| code | meaning | what a wrapper should do |
| --- | --- | --- |
| `0` | the work ran and did what it was asked to | nothing |
| `4` | the work did **not** run, and nothing is wrong: the drive is unplugged, the folder is paused, the folder was already syncing, or another host holds this task's lease. Recorded as `deferred` or `busy` | **nothing — do not alert** |
| `1` | the work ran and failed, or a stored outcome this build cannot read was recorded. The reason is in the run's `detail` | alert; a retry may work |
| `2` | the selector is wrong, or the task is off or disabled | fix something; retrying changes nothing |
| `3` | a prerequisite is missing — in practice, `git` | install it |

`4` is the one that did not exist before tasks did, and it is worth the number.
Folding a deferral into `0` would make an external drive unplugged for a month
indistinguishable from a nightly sweep that is working. Folding it into `1` would
page somebody every night for §6's *an unplugged volume is absence, never
failure* — and an alert that fires nightly for a normal condition is an alert
nobody reads. Nothing that worked before returns `4`: it is reachable only from
`tasks run`.

A deferred or busy run does not eat its slot. Whatever window was armed is
replaced by the sooner of *a minute from now* and the next scheduled instant, so
the sweep happens in the minute after the drive comes back rather than tomorrow
night.

**That one-minute retry and the fifty-run cap interact, and the interaction can
cost you the record.** A `scheduled` task whose condition stays unmet — a
removable folder whose drive is out — defers, re-arms a minute later, defers
again, and writes a row every minute. Fifty minutes of that evicts everything
older, so `tasks status` a month later shows fifty identical `deferred` rows from
the last hour and no trace of the last successful sweep. If you need the history
to survive a long absence, `tasks disable` the task while the drive is away, or
drive it from the timer with `--mode manual` so the cadence is the timer's and
nothing re-arms a minute later. This is a real limit of a bounded log, not a
fault: the cap is what stops a schedule doing its job from growing `sync.db`.

**`tasks run` does not check whether the task is due.** It performs the work,
every time, which is what makes a `cron` entry, a systemd timer and a person at
a prompt behave identically — and what makes the timer's own cadence the one that
matters for that driver (see below). A schedule window still in the future is
left alone, so a run now is not a request to skip tonight's; a window that was
**already open** when the run finished has just been served, and is re-armed to
the following instant rather than firing again on the next tick.

The five recorded outcomes are `ok`, `busy`, `deferred`, `failed` and
`abandoned`. `abandoned` is written *by the next host*, when it reclaims a lease
whose holder never closed its run — so a killed process leaves a closed record
rather than a wedged row.

### `--json`

The global `--json` flag works on either side of the subcommand and makes the
output a document whose field names are the contract. camelCase throughout,
matching `sizeBytes` and `profileId` elsewhere in this document.

`tasks list` emits `{ "tasks": [...], "unknown": [...] }`. Both keys are always
present, the empty array included — an absent `unknown` would make "this build
can read everything stored" indistinguishable from an older consumer's document.
Each `unknown` entry is `{ "id", "reason" }`.

A task carries eleven keys, always all eleven:

```json
{ "id": "nightly", "kind": "release", "mode": "scheduled", "enabled": true,
  "profileId": null, "profile": null, "schedule": "0 3 * * *",
  "nextDueMs": 1764000000000, "runningHost": null, "leaseUntilMs": null,
  "lastRun": { "id": 7, "taskId": "nightly", "startedMs": 1763913600000,
               "finishedMs": 1763913604000, "outcome": "ok",
               "detail": "released 3 paths (5242880 bytes) from 1 folders, 0 declined, 0 already syncing, 0 unavailable",
               "host": "01J8ZQ…#48213" } }
```

A task's `runningHost` and a run's `host` are the same string,
`<device-id>#<pid>`. The device id alone would not do — on Linux the daemon and
the app can share one data directory's `sync.db` and therefore one device row —
and the pid is also the only part a person can check against a process list to
see whether the holder is still alive.

`profileId` and `profile` are `null` rather than absent, because here `null` is a
**real value**: a host-wide task belongs to the machine rather than to a folder,
and that is an answer. A `profileId` that is *set* while `profile` is `null` is
the other case — a task bound to a folder that is gone.

A run carries seven keys, plus `unknownOutcome` **only** when the store held a
spelling this build cannot read. That conditional key is the whole contract of
the run document: `outcome: null` alone cannot separate "still in flight" from "a
newer keeper wrote something we cannot read", so the presence of the second key
is the signal, which is exactly why it is absent rather than null in the first
case. `startedMs` and `finishedMs` are absolute instants, never countdowns — a
countdown is stale the moment it is serialized.

The other envelopes: `tasks status` emits `{ "task": …, "runs": [...] }`;
`tasks run` emits `{ "task", "run", "outcome", "exit" }`, where `run` is `null`
when a lease held elsewhere meant no run of ours was ever opened, and `exit`
repeats the process status so a caller that captured stdout need not consult two
channels; and `tasks set` emits `{ "task": … }` — the row **read back from the
store**, never the row that was submitted.

`tasks enable`, `tasks disable` and `tasks forget` each emit
`{ "results": [ … ] }`, **one entry per id you named, in the order you named
them**. The shape does not depend on how many ids that was: a contract whose
envelope changes with the argument count is one a consumer has to branch on
before it can parse. Each entry carries a fixed five keys, always all five:

```json
{ "results": [
  { "task": "nightly", "outcome": "saved", "effect": "rearmed", "reason": null,
    "row": { "id": "nightly", "kind": "sync", "…": "…" } },
  { "task": "weekly", "outcome": "missing", "effect": null, "reason": null,
    "row": null },
  { "task": "hourly", "outcome": "refused", "effect": null,
    "reason": "task 'hourly' was changed elsewhere since this was opened …",
    "row": null } ] }
```

`outcome` is `saved`, `forgotten`, `missing` or `refused`. `effect` is
`created`, `updated` or `rearmed` and is non-null **exactly** when `outcome` is
`saved` — only `created` and `rearmed` mean the task came back into service and
armed afresh. Of these three verbs, none can produce `created`: only `tasks set`
creates a row, `enable` and `disable` answer `missing` for an id no row answers
to, and `forget` never saves anything. So a consumer of `enable`/`disable`
receives `updated` or `rearmed`, and needs no branch for `created`. `reason` is
keeper's own refusal sentence, verbatim, and is non-null exactly when `outcome`
is `refused`. `row` is the task **as re-read after the write**: the row that was
written, never the row that was submitted. It is `null` for every non-`saved`
entry — for a forgotten task there is no row left to describe, and echoing the
fields of something that no longer exists would invite a consumer to believe it
still does — and it can also be `null` on a `saved` entry, when the re-read could
not find the row (another host forgot it in between) or could not run at all. The
receipt still says what happened; `row` is only the store's answer afterwards.
Every "not applicable" is `null` rather than an absent key, so the key set never
moves.

### The release task, and its three modes

§9's release sweep rides the first successful sync after a window expires. A
`release` task is a **second driver** for that same sweep, and the mode on the
task decides how the two relate:

| release task | the success edge (§9) | `tasks run <id>` |
| --- | --- | --- |
| **none stored** | runs, exactly as before | — |
| `off` (or `enabled = 0`) | does not run | refused: an "off" that still runs when asked is not off |
| `manual` | **does not run** | runs |
| `scheduled` | still runs | runs |
| stored but **unreadable** by this build | **runs** — see below | refused: the row cannot be selected either |

**The first row is the important one: with no release task stored, nothing about
§9 changes.** That is the arm an un-migrated `sync.db` takes, and it is why
upgrading into this feature changes nothing at all about when content is
released. `scheduled` *adds* a driver rather than replacing one — somebody who
put the sweep on a schedule did not thereby ask for less housekeeping than they
had — while `manual` is the ask this feature was built for: *deletion does not
have to be automatic, it can be a script run at the right time*.

A folder's own release row outranks a host-wide one, and where several apply the
least permissive wins. And if the task table cannot be read **at all** — the
other host holding a write lock, say — the sweep declines that pass rather than
guessing that nobody switched it off, because the honest answer to "may I delete
content" when the governing instruction is unreadable is no.

**The last row fails the other way, and it is worth knowing before you rely on an
`off` row.** A whole unreadable *table* declines; a single unreadable *row* does
not. Governance is folded over the rows this build could parse, and a row whose
`kind` or `mode` a newer keeper wrote is not among them (NFR-43 lists it as
unknown instead), so governance resolves to *nothing stored* and the §9 success
edge sweeps exactly as if the row were absent. This is reachable: it is the same
forward-compatibility case §14 describes above under *unhosted*, and it arises
when two keeper versions share one `sync.db` or when one host is downgraded. If
you are switching automatic release **off** and two versions are in play, verify
with `keeper-syncd tasks list` on the **older** binary that the row appears under
`tasks` and not under `unknown` — a row it lists as unknown is a row it will not
honour.

One more release-task answer is worth knowing before it surprises you: a run
where **nothing looked** is normally recorded `deferred` and exits `4`, not `0`.
That covers a folder whose `releaseTtlMs` is `0`, one whose large-file support is
off, one whose folder configuration is faulted, one whose own release row says
`off`, and a host whose every folder is paused. Counting those as swept would have
made *released 0 paths from 10 folders* mean either "ten folders had nothing due"
or "ten folders refused", and the operator who most needs that difference is the
one who asked for a run and got silence. The **one** exception is a host with no
folders configured at all: that is `ok` and exit `0`, deliberately, because a box
with nothing to sweep has nothing wrong with it and never will until somebody adds
a folder — so a wrapper that treats `0` as "the sweep is working" should also be
watching that the box still has the folders it is supposed to have.

### Which host actually runs a task — the platform asymmetry, stated once

This is the part to read before setting a schedule, because the two platforms
are genuinely not the same and the difference is load-bearing rather than a gap
somebody will close next month.

**On Linux there is a real background host.** `keeper-syncd watch` evaluates due
tasks on the supervisor tick it already runs, so with the systemd user service
enabled **and lingering turned on** tasks run with nobody logged in. Lingering is
not optional and not a nicety: a `--user` unit is stopped when its user's last
session ends, so without `loginctl enable-linger $USER` the daemon dies at logout
and its schedule stops with it. A systemd **timer** calling `keeper-syncd tasks
run` is the second way, needs no daemon at all, and needs lingering for exactly
the same reason — see the pair below.

**On macOS keeper ships no background host for the daemon.** A
`keeper-syncd-aarch64-apple-darwin` binary *is* published (§13), so its verbs run
there by hand or from a `cron` entry you write yourself — but keeper ships **no
launchd agent**, so nothing starts `watch` and nothing triggers `tasks run`
unless you arrange it. The host keeper does provide is the desktop app, and it is
a real one: closing the window hides it and keeps the process, the engine and its
notifications alive, and launch-at-login exists. But **quit means quit** — a task
runs only while keeper is running, and the Tasks view says so rather than
implying a schedule that cannot fire.

A task that **no present host can run** reads **unhosted**, with the reason,
rather than *enabled and quiet*. Exactly three states produce it: a task bound to
a folder keeper no longer syncs; a `scheduled` task with no schedule stored; and
a task whose `mode` is a spelling this build does not understand, which is what a
newer keeper on the other host can write. A task that is `off` or disabled is
**never** unhosted, whatever else is wrong with it — that gate is asked first,
because raising an alarm about a row somebody deliberately silenced is noise. A
`manual` task is not unhosted either, and reads *on request* — unless its folder
is gone, which defeats being asked as thoroughly as it defeats a schedule, so
that gate sits above every mode gate. A reason is attached to the unhosted
verdict and to nothing else, so a reason present at all **is** the alarm.

In the app, ⌘8 opens **Tasks**, and it is now a place you can work rather than
only look. Every row states its kind, **its mode**, its schedule, the host that
will actually run it, its next due time, its missed-window policy, and its last
run — the **outcome word and the line that run reported**, not merely that it
ended; a run with no detail renders as absence rather than as an empty string,
because those are different facts. A task that carries a **description** shows
it under its name; a blank one shows nothing, because a heading over an empty
string reads as a failed read. Each row offers **Run now**, **Edit**, **Forget**
and **Runs**:

- **Add a task** is a form in the pane's header, and **Edit** is the same form
  seeded from the row you pressed it on. Every refusal keeper makes at the write
  door — a malformed id, a schedule it cannot parse, `scheduled` with no
  schedule, a kind that differs from the stored one, a missed-window delay
  shorter than the grace period — is shown **verbatim**, in the form that asked
  for it. The form re-implements none of those rules: it carries no cron regex
  and does not trim what you typed, so a task is never stored under a name
  nobody wrote.
- **Run now** performs the work **whether or not a window is open, and does not
  move the schedule** — the same contract `keeper-syncd tasks run` has always
  had, said in the pane beside the button rather than only here. A scheduled
  task can therefore be run by hand at any time; the only three things that
  refuse a person are a task that does not exist, one that is `off` or disabled,
  and a live lease held by the other host.
- **Forget** asks first, and says what it deletes: a record, never content.
  Nothing a task ever did is undone by forgetting the task.
- **Runs** opens that task's history — the same bounded, newest-first list
  `tasks status` prints, with the outcome, the time, the host and the detail for
  each run. The control says how many runs the open section holds and nothing at
  all while it is shut, because the history is read when you open it and a count
  keeper has not read is one it must not print. A full section says once that
  older runs are trimmed: the read asks for twenty and the store keeps the fifty
  most recent for each task, so the end of that list is not the end of the
  record.
- **Edit is not offered** on a row whose kind or mode this build cannot read.
  The store would refuse the write, so the control could only fail.

A failure notifies **once per onset** — on the `healthy → failing` edge, not
once per attempt — which is the engine's existing rule and exists because a
text-keyed version of it once produced thousands of notifications an hour.

One honest limit on that view, and one thing it does check that you might expect
it not to. The limit: its Linux daemon verdict is computed from
`keeper-syncd.service` being enabled **and** resolving the same data directory,
which by default it does not (`~/.local/share/keeper-sync` against
`~/.local/share/dev.tgorka.keeper`) — that case gets its own sentence rather than
being reported as a working daemon. But a box driven **only** by the timer pair
below has no `keeper-syncd.service` enabled at all, so the app names itself as
the host for those tasks: the timer still runs them, and the view does not know
the timer exists.

And the verdict **does** check lingering, so *logged in or not* means it. There
are two daemon sentences, not one, because `systemctl --user is-enabled` answers
*wanted at login* and not *survives logout*:

- lingering on — *"the keeper-syncd unit on this machine runs this, logged in or
  not"*
- lingering off — *"the keeper-syncd unit on this machine runs this while you are
  logged in — lingering is off, so its schedule stops when your session ends"*

The app asks by stat-ing `/var/lib/systemd/linger/$USER`, which is not a guess
at the answer `loginctl show-user "$USER" --property=Linger` would give: it is
the same answer. That property's getter in logind is one call to
`user_check_linger_file`, whose entire body is `access()` on that path, and
`loginctl enable-linger` is what creates the file. A machine with no systemd at
all has no such file and no `systemctl` either, so it reads as *no daemon* and
never reaches a daemon sentence. If neither `$USER` nor `$LOGNAME` is set the app
cannot form the name and reports the session-only sentence — under-claiming the
daemon's reach rather than promising a run that will not happen.

### The *Paced* rows: what else this host paces, and why you cannot drive them

Below the tasks, the same view lists the other periodic work this machine does,
as a visibly distinct read-only class: each folder's **scan**, its daily
**scratch sweep**, and — where a folder has a notes vault — the **notes
cadence**. They are there because *"has keeper looked at this folder lately"* is
a fair question and nothing answered it before.

**They are projected, not scheduled, and the difference is the whole point.**
A *Paced* row carries a standing and a cadence and nothing else: **no next due
time, no last run, no history, and no buttons at all** — no Run now, no schedule
field. That is not an unfinished view. Two of these three have their own
standing look-gate, and a schedule laid over a gate that still stands is a
schedule that does not schedule: it would report itself set and be declined by
an interval that knows nothing about schedules. And the scan is not even a clock
in the first place — keeper walks a folder for three independent reasons, and
**two of them are filesystem events**: the watcher saw something, or a file
that was still being written has finished settling. A control saying *you can
change when this happens* would be false about work an event triggers.

There is also nothing to remember. The next-scan and next-sweep instants live in
memory and are discarded when the process ends, and a finished journal unit is
deleted rather than recorded — so the view under-claims deliberately rather than
inventing a last-run line it could not stand behind.

Four standings, and they are four different answers:

| standing | what it means |
| --- | --- |
| **paced** | the clock really is pacing this, and the cadence beside it is the one in force — `pollIntervalMs` after its floor is applied, never the number stored on the row |
| **paused** | the folder is paused, so nothing paces it and **no cadence is shown**. A cadence beside *paused* would be a promise nothing is keeping |
| **governed** | a `scheduled` **sync task** has taken this folder's paced sync poll over, so the task's schedule is the cadence — see *What a scheduled sync task does to a folder's polling* below. No interval is shown, because none is in force |
| **unregistered** | a notes row only: the folder holds a vault, but keeper has no vault *registered* for it, because the vault folder could not be found when the registry was last built. Nothing paces it, and it is not waiting on a clock |

**A configured vault and a paced vault are two different facts**, which is why
the fourth standing exists. The registry is rebuilt at launch and when a vault
is flagged or unflagged — not when a drive comes back — so a vault on a disk
that was away at launch stays unregistered for the session. The row says so
rather than reciting a cadence nothing is keeping.

**Pausing a folder pauses its vault too.** It did not always: the vault cadence
is the app's own, and its push arm calls the same schedule-blind `sync_once`
that **Sync now** calls, so a paused folder's notes were still committed and
pushed on their cadence, and again when the window lost focus or the app quit.
The gate now sits in the automatic callers — the cadence tick and the quit
flush — and not in `sync_once`, because a person pressing Sync now on a paused
folder is asking for exactly that and must still get it. Work that was owed when
the folder was paused stays owed: the phase is left untouched, so resuming the
folder serves it rather than losing it.

Nothing here writes a `tasks` row, and nothing here registers a clock, an
interval or a due-gate: every row is derived, at read time, from state the view
had already fetched. If the projection cannot be read, the view shows the
refusal and keeps the rows it had — and the task list above it is untouched.

One thing the section says in words, because an absence is indistinguishable
from a bug: these rows have **no buttons at all** — no Run now, no schedule
field, no history. It says *none of it can be started from this section* rather
than *nothing here can be run on demand*, because the latter is false: a
folder's own **Sync now** is on the Sync pane, and a vault is flushed every time
the window hides. A sentence written to stop somebody hunting for a control must
not hide the control they were looking for.

#### What a scheduled sync task does to a folder's polling

Give a folder a `sync` task in `scheduled` mode and that schedule **replaces**
the folder's own backstop poll and its five-minute remote poll: the folder is no
longer looked at every fifteen seconds, nor its remote asked every five minutes,
as well. One driver, not two. Before it worked this way, a folder with
an hourly sync task was synced hourly *and* every fifteen seconds, and the
task's run line took the credit for work the ordinary poll would have done
anyway. `off` and `manual` take nothing away — a `manual` task adds a button,
and a folder is paused by pausing the folder, never by a task row somebody
forgot to delete.

Only an **enabled** scheduled row drives this. Among Sync rows in the same
tier, one such row is enough to stand the paced poll down even if a sibling is
manual or disabled. This fixes a pre-existing trap in hand-authored task lists,
not just keeper's proposals. Switching the only scheduled row off restores
the poll; folder-specific rows still outrank host-wide rows.

Two things are deliberately **not** stood down with it, and both are things you
would miss:

- **The watcher and the settle window.** A file you just saved is still picked
  up at once. A schedule owns the folder's *idle* cadence and nothing else. If
  it owned the event triggers too, a folder on an hourly task would look dead
  for an hour after you saved something, and a file that finished downloading
  would wait out the schedule instead of its own settle window.
- **The Sync pane's own status walk.** The Pending list keeps refreshing for a
  governed folder exactly as it does for any other — every mirrored folder, at
  most one full walk a minute each, for as long as the Sync pane is open (§12).
  That list is the one place the work accruing between two scheduled windows is
  visible, so a governed folder is the last one whose list should go quiet. It
  costs a walk a minute while somebody is watching, and it is worth it.

The second of those is the honest small print on *governed*. The standing means
**this folder's paced sync has stood down**, not that nothing ever looks at the
folder. That walk syncs nothing and queues nothing; it fills a list.

### A window that passed while nobody was home

Every task carries one answer to *what should happen to a window that fell due
while nothing was hosting this task*. It is one column, `on_missed`, writable
with `keeper-syncd tasks set --on-missed <run-now|delay|skip>` and from the ⌘8
form's **If a window is missed** field, and it is the owner's three words:
**run it now**, **run it after a delay**, or **skip it and wait for the next
window**. On the command line the vocabulary is kebab-case (`run-now`); in the
column, in `--json` and in both renderings it is `run_now`. That is the only
place the two spellings diverge.

**All three serve a window normally while a host is present.** They differ only
about a window nobody was here to serve, which keeper concludes once the window
has been open for **15 minutes** (`TASK_MISSED_GRACE_MS`). Inside that grace
every setting answers *run*, because a policy that acted sooner would not be a
missed-window policy — it would be a re-timing of the schedule you wrote.

| setting | what it does to a window nobody served |
| --- | --- |
| **`run_now`** | serves it on the first tick that sees it, **once**, however many windows went by |
| **`delay`** | serves it **a delay after a host noticed it** — thirty minutes (`TASK_MISSED_DELAY_MS`) unless the task carries its own. The anchor is the noticing, not the window |
| **`skip`** | abandons it and arms the next natural window instead |

`run_now` is the default, and it is the default because it is textually what
this code has always done unconditionally: **an upgrade changes no existing
install's meaning.** It is also precisely `Persistent=true` semantics
in-process, which is the same rule the shipped systemd timer already words for
itself — a trigger missed while the machine was off fires once when it comes
back, once and not once per missed day.

**The delay is the task's own, and thirty minutes is only what it falls back
to.** `keeper-syncd tasks set --missed-delay <MINUTES>` stores one on the row
and `--no-missed-delay` takes it off again, and those are two genuinely
different answers rather than an awkward spelling: storing nothing means *follow
keeper's own number, whatever it becomes*, while `--missed-delay 30` means
*thirty minutes even if that number moves*. It is kept whatever `--on-missed`
says, so switching to `skip` and back does not throw it away, and the ⌘8 form
writes the same field. `tasks list` shows a stored one in the row's bracket as
`[on missed: delay 45m]` — minutes when the value divides into them, raw
milliseconds when it does not, and nothing at all when the task simply uses
keeper's; `--json` carries it as `missedDelayMs` unconditionally.

**A delay below the grace period is refused, with the reason, and that floor is
not a taste.** Fifteen minutes is how long a window must sit open before keeper
concludes nobody was home, so a delay shorter than it would be spent before the
window it holds back counted as missed: the next tick would serve the window and
`delay` would be spelling `run_now`, at the price of one extra write and one
`postponed` row per absence. The ceiling is one year — the same one a schedule
has, and for the same reason. Both refusals come from the store and are shown
in the form's own words, wherever the write came from.

**One missed window yields one run under every setting, and that is a safety
property rather than a convenience.** No policy implements it; it is a property
of the record. A task's next window is **one stored instant and not a queue**,
so overdue-by-one and overdue-by-two-hundred are the same state, and the
replacement instant is computed from the moment a run **finishes** rather than
from the window it served — otherwise a run that overran its own window would
come due again the instant it ended. Nothing enumerates the windows that went
by, so nothing can serve them. It matters more than tidiness because of what one
of the kinds does: a `release` task deletes local content, so N catch-up sweeps
would be N deletion passes nobody chose. A laptop shut for a week releases once
when it comes back, not seven times.

The other two act by **writing** rather than by waiting, and the instant they
write is the row's own `next_due_ms`. Three things follow, and they are the
reason the delay's anchor is the noticing:

- A host back two hours late is already past any instant derived from the
  window itself, so anchoring there would serve it immediately — which is
  `run_now` under another name.
- The wait is a persisted instant rather than a decision retaken each tick, so
  the claim's own `next_due_ms <= now` condition holds the run back, and a
  restart *inside* the delay still respects it.
- A delay that lands past the next scheduled instant simply wins. The window is
  one stored instant and not a queue, so the natural windows inside the delay
  are not run and **no backlog accrues**.

**A declined window is a recorded fact, not silence.** Both settings that do
not run a window close a zero-duration run for it — outcome `declined` for
`skip`, `postponed` for `delay` — and zero duration is the honest length of
something that did not run. The detail names the policy that decided, the
window it decided about and the instant that replaces it, as absolute times, so
the line stays true however long after the fact it is read. The last-run line
moves and the history says what happened, instead of a nightly sweep going
quiet for a night. The two spellings are deliberately not shades of one word: a
**declined** window will never be served, a **postponed** one will be, later.
Neither carries failure vocabulary, because nothing went wrong in either.

Two honest edges. If the other host sharing this `sync.db` armed, ran or moved
the same window first, the compare-and-set declines to undo it and **no record
is written** — a row here would claim this host decided something it did not.
And `skip` needs somewhere to move the window to: a schedule with no next
instant this build can find leaves the declined window unreplaced, logs that it
will not run, and records nothing. Both are rare, and neither is a failure.

One refusal worth knowing: a policy spelling this build does not recognise —
a row written by a newer keeper — makes the task **listed but not run**. It is
never guessed as `run_now`, because guessing in that direction would run a
window its author asked to skip.

### Exactly one runner, whoever asks

A task row carries `runningHost` and `leaseUntilMs`, claimed in the same single
`UPDATE` that opens the run — the claim the transfer journal already uses — so
two supervisors cannot take one row. This matters on Linux, where the daemon and
the app can both be running against one `sync.db`. The lease lasts **one hour**
and an expired one is reclaimable, so a killed host does not wedge a task
forever; the reclaiming host closes the orphaned run as `abandoned`. A
`keeper-syncd tasks run` that meets a live lease exits `4` and records `busy`:
nothing failed, and nothing happened either.

A host that quits mid-run hands back the leases of the tasks it is **not**
running and leaves the one it is. That lease then expires the ordinary way,
which is why the expiry rule above is the floor and not the exception —
releasing it early would let the other host open a second concurrent run over
the same git tree.

A task never holds a git index concurrently with its host's own sync pass. Both
kinds take the very reservation the sync tick takes, so that is a structural fact
about the code rather than a convention — which is also what makes exit `4`'s
"the folder was already syncing" reachable rather than aspirational.

### The systemd timer pair — a schedule with no app and no GUI

Two files ship beside the daemon's own unit, in `packaging/`:

```
keeper-syncd-tasks@.service    # a oneshot: `keeper-syncd tasks run %i`
keeper-syncd-tasks@.timer      # the trigger
```

Both are **templates**, and the instance name is the task id — the same string
`tasks list` prints — so one pair of files drives every task on the box:

Both need **systemd 244 or newer**. The service sets `Restart=` on a
`Type=oneshot` unit, which systemd refused outright until v244 relaxed the rule;
before that, `daemon-reload` logs *"Service has Restart= setting other than no,
which isn't allowed for Type=oneshot services. Refusing."* and the unit never
loads, so the timer fires every night onto nothing. Debian 11, Ubuntu 20.04 and
RHEL 9 are all newer; Debian 10, Ubuntu 18.04 and RHEL 8 are not. On one of
those, delete the unit's `Restart=`/`RestartSec=` pair and let the timer's next
trigger be the retry — everything else in both files is older than v244.

Run this from the repository root, where `src-tauri/` is the cargo workspace:

```
# 1. the binary, and the two units
install -Dm755 src-tauri/target/release/keeper-syncd ~/.local/bin/keeper-syncd
cd src-tauri/crates/keeper-syncd/packaging
install -Dm644 keeper-syncd-tasks@.service ~/.config/systemd/user/keeper-syncd-tasks@.service
install -Dm644 keeper-syncd-tasks@.timer   ~/.config/systemd/user/keeper-syncd-tasks@.timer
systemctl --user daemon-reload

# 2. lingering — REQUIRED, not optional. Without it every --user unit on this
#    box, this timer included, stops when your last session ends.
loginctl enable-linger "$USER"
loginctl show-user "$USER" --property=Linger     # must print Linger=yes

# 3. the task
keeper-syncd tasks set nightly --kind release --mode manual

# 4. the cadence. NOTE THE EMPTY ASSIGNMENT: OnCalendar= is a LIST, so a
#    drop-in that only adds a value leaves the shipped `daily` in place and the
#    timer then elapses TWICE. The empty line clears the list first.
systemctl --user edit keeper-syncd-tasks@nightly.timer
#   [Timer]
#   OnCalendar=
#   OnCalendar=*-*-* 03:00:00

# 5. enable the TIMER, then read back what systemd actually resolved
systemctl --user enable --now keeper-syncd-tasks@nightly.timer
systemctl --user list-timers 'keeper-syncd-tasks@*'
systemctl --user show keeper-syncd-tasks@nightly.timer -p TimersCalendar

# 6. prove it end to end, without waiting for 03:00
systemctl --user start keeper-syncd-tasks@nightly.service
keeper-syncd tasks status nightly
```

Step 2 is the one people skip, and skipping it produces a schedule that works
until you log out and silently never again. **Step 4's empty `OnCalendar=` is the
other one**, and it is the more expensive: forget it and a `release` task deletes
content at midnight as well as at the hour you chose, which nothing at setup time
reveals — `list-timers` shows only the *next* elapse, which is why step 5 also
reads `TimersCalendar` back, and that is the line that shows both entries if you
left both. Step 6 is worth doing once: it exercises the real unit, and
`tasks status` then shows the run it produced, with its outcome.

Enable the **timer**, never the service. The shipped service has no `[Install]`
section at all, so `systemctl --user enable` on it answers *"The unit files have
no installation config"* rather than doing something subtly wrong — that absence
is deliberate, because a timer-driven oneshot that *could* be enabled would run
once at login and never again, which looks like it worked.

**Not every task id can be a systemd instance name.** keeper stores any id that
is not empty and not padded with whitespace, so `night sweep`, `sync@home` and
`réveil` are all valid tasks; a systemd unit name admits only ASCII
alphanumerics and `: - _ . \`, with `@` as the instance separator, and caps the
whole name at 256 bytes. Anything outside that is unusable here: `systemctl`
refuses the name, or you reach for `systemd-escape` and — because the unit passes
the instance name through verbatim, which is what keeps ordinary hyphens working
— keeper receives the escaped spelling (`night\x20sweep`) and answers *no such
task*, exit `2`. That refusal writes **no run row**, so it is invisible to
`tasks list`, `tasks status` and the Tasks view. Choose a timer-driven task's id
when you create it: keeper has no rename verb, and `tasks forget` followed by
`tasks set` throws away the run history that is the whole point of a task.

**The timer's `OnCalendar` is the cadence for this driver, so set it to when you
want the work to happen.** This is the one thing about the pair that is easy to
get wrong, and it is worth being blunt: `tasks run` **performs** the task every
time it is called and never consults the task's `schedule` column. Asking for a
run now is not asking whether a run is due — that is `tasks run`'s whole
contract, and it is what makes a `cron` entry and a person at a prompt behave
identically. The `schedule` column is read by the **in-process** hosts: the
`keeper-syncd watch` daemon's tick and the desktop app's. So an hourly trigger on
a task whose schedule reads `0 3 * * *` does the work twenty-four times a day,
not once. The shipped default is `OnCalendar=daily`, deliberately conservative,
and step 4 above is how you change it without editing a shipped file.

**Two more directives move a run away from the instant you wrote, and both are
shipped on.** `RandomizedDelaySec=3600` spreads the wake over an hour, so an
`OnCalendar=*-*-* 03:00:00` drop-in actually fires at a uniformly random point
between 03:00 and 04:00 — `list-timers` showing a NEXT column up to an hour later
than you typed is the timer working, not a fault. It exists because a fleet of
boxes all hitting one forge at exactly the same second is a self-inflicted
thundering herd; lower it if a folder is only attached during a narrow window,
because a run whose jitter pushes it outside that window defers instead. And
`Persistent=true` means a trigger missed while the machine was off fires **once**
when it comes back rather than waiting for tomorrow — so a laptop shut overnight
runs its release sweep after boot, not at 03:00. That catch-up is jittered too.
Both are worth keeping and neither is worth discovering as a surprise deletion.

Which `--mode` to pair with the timer follows from that:

| you are running | give the task | why |
| --- | --- | --- |
| the timer only, no `watch` service and no app | `--mode manual` | nothing schedules the task, so the timer is the whole cadence and there is exactly one to read. `--timer` changes nothing here: with no in-process host pacing the task there is no window to demand, and demanding one would make the timer never fire |
| the timer **and** `keeper-syncd watch` | `--mode scheduled` with a schedule | **Safe, and it was not before.** Two drivers reach one window here, and until the shipped unit passed `--timer` both of them ran it: an ordinary `tasks run` deliberately claims *without* asking whether a window is open, while the daemon's next tick claimed the same past window independently, so one missed window yielded two runs — two full sync passes, or two deletion sweeps, at instants nobody chose. With `--timer` the run demands an open window exactly as the daemon's own due-gate does, so the two race for the one window and keeper's single conditional `UPDATE` gives it to whichever arrives first; the loser records nothing at all. Two things still move the daemon's next window and neither is obvious. If the window was already open when the timer's run finished, it has just been served and is re-armed to the following instant. And if the run recorded `busy` or `deferred` — the folder was mid-sync, the drive was out — that arm is taken *before* the trigger is even consulted and rewrites the window to the sooner of the next scheduled instant and one minute from now: a timer run that did nothing at 00:00 can leave the daemon sweeping at 00:01 instead of at the 03:00 you chose. Give the timer the coarser cadence, or prefer `--mode manual` above |
| neither, for now | `--mode off` | every trigger is refused, this one included, and the unit exits `2` without retrying |

One cosmetic wrinkle in the `manual` arrangement, so it does not read as a
contradiction. The window arithmetic that re-arms a `busy` or `deferred` run does
not consult the mode, so the first timer-driven run that defers writes a
`nextDueMs` a minute ahead onto a `manual` task — and the Tasks view and
`--json` will both show a next-due instant for a task that has no schedule.
Nothing acts on it: the due-gate answers *nothing to do* for any mode but
`scheduled`, so the task still runs only when the timer asks. Read the timer, not
that field, as the answer to *when will this happen* on a manual task.

**`--timer` is the unit's flag, and it is not for you.** A person at a prompt,
or a script somebody wrote, runs `keeper-syncd tasks run <task>` without it and
gets exactly what that verb has always meant: the work is performed, now,
whether or not a window is open. That is deliberate and it is the whole contract
of the verb — *run it now* must not quietly become *run it if due*. Nothing
about the process can tell a timer from a person, either: the shipped unit runs
the same binary with the same argv shape somebody would type, so an environment
probe or a TTY test would be a heuristic that is wrong silently on the one box
where this matters. Only the caller knows, so the caller says.

The consequence, stated so it is not a surprise: on a `--mode scheduled` task
whose window is **not** open, `tasks run --timer` exits `4` and does nothing.
That is the fix working, and `4` already means *did not run, nothing wrong*.

What stays in keeper either way is everything keeper can be asked about: the
task's name, kind, target, mode, its whole run history, and the schedule the
in-process hosts honour. Putting a cadence in a unit file *instead of* a task —
no row at all, just a timer — is what AD-136 rejected, because then `tasks list`
and the Tasks view would have nothing to show and nothing to report on.

The unit honours the exit taxonomy twice over, because systemd asks two separate
questions. `RestartPreventExitStatus=2 3 4` answers *should this be retried*: a
configuration error, a missing `git` and a deferral are the three numbers a
restart cannot help, and a `4` retried every minute is that nightly alert nobody
reads. `SuccessExitStatus=4` answers *was this a failure*, and it is the line
that matters more than it looks: `RestartPreventExitStatus` suppresses only the
restart, so without it every night an external drive is out would end with the
instance in `failed` — red under `systemctl --user status`, listed in
`systemctl --user --failed`, firing any `OnFailure=` hook on the box. That is
systemd raising the very alert the exit code exists to prevent, and it would also
make step 6 of the install above print *"Job for
keeper-syncd-tasks@nightly.service failed"* at the moment it is meant to prove
the install works. `2` and `3` stay genuine failures. `1` stays restartable,
bounded by `StartLimitBurst=3` within `StartLimitIntervalSec=600`, after
which the instance waits for the timer's next trigger. The daemon unit's stop
contract is deliberately **not** copied: `watch` installs a SIGTERM handler and
finalizes under a 10 s bound, `tasks run` installs none — it does not need one,
because a task is idempotent and safely abandonable, and a run killed mid-flight
is closed as `abandoned` by the next host to reclaim its lease.

**One overlap keeps no record at all, and it is the only one that does not.** A
held lease records `busy`; a held per-folder reservation records `busy`; but a
trigger that arrives while the previous run is *still going* is not a run at all
— systemd merges the new start job into the in-flight one, nothing is spawned,
and the timer's own stamp advances so `Persistent=` will not catch it up either.
No `task_runs` row is written, so that skipped night is invisible to `tasks
list`, `tasks status`, `--json` and the Tasks view alike. The unit sets no
`TimeoutStartSec` on purpose — a host-wide sync task's duration is not knowable
from a unit file, so any number written there would eventually kill real work —
which means the defence is yours: **keep the cadence coarser than the work.** If
a task can take more than an hour, do not trigger it hourly, and check
`systemctl --user status keeper-syncd-tasks@<id>.service` if a night looks
missing from the history.

A plain `cron` entry is the same thing with less ceremony, and reaches the same
code path:

```
0 3 * * *  /home/you/.local/bin/keeper-syncd tasks run nightly
```

A timer, a `cron` entry, the daemon's tick and a person at a prompt all take the
same lease, walk the same refusals and leave the same row in the history. There
is no privileged caller.

**No launchd agent ships, and that is a recorded gap rather than an oversight.**
A macOS `keeper-syncd` binary is published, and the same one-shot verb works
there — a `cron` entry in your own crontab reaches the identical code path. What
keeper does not ship is a plist that starts anything, so on macOS the desktop app
is the host keeper provides, with the limits stated above. `docs/decisions.md`
D-3 names a launchd agent as the revisit trigger.

---

## 15. Making a folder visible to agents

> For tgdrive and neuradrive this section is replaced by §23 (`keeper-cli files keep`, story 119.6):
> a server holds a drive's pins as a read-only folder, and an agent reads the drive through its
> domain's manifest. What follows applies to folders still synced through git.

The reason to run `keeper-syncd` on a dev box or a container rather than the
desktop app: an autonomous agent working in that environment sees a plain
directory, kept in step with a repository, with no application running.

```bash
cargo build --release -p keeper-syncd
install -m 0755 src-tauri/target/release/keeper-syncd ~/.local/bin/

keeper-syncd init
keeper-syncd add --name agent-data \
  --path ~/agent-data \
  --remote https://forgejo.example.com/dev/agent-data.git \
  --branch main
keeper-syncd doctor          # confirms git, paths, watcher limits, disk
keeper-syncd watch           # or run it under the systemd unit
```

Credentials never go in the config. Supply one of:

```bash
export KEEPER_SYNC_SECRET_SYNC_<PROFILE-ID>_CREDENTIAL='<token>'
# or, for a long-running daemon:
install -m 0600 /dev/stdin ~/.config/keeper-sync/secrets/sync-<profile-id>-credential <<< '<token>'
```

A secret file that is group- or world-readable is **refused**, not warned about.

Agents then read and write `~/agent-data` as an ordinary directory. Everything
in this document still applies to it: only complete files are committed (§4),
divergence produces conflict copies rather than prompts (§5), large files go
through LFS (§8), every change carries provenance naming the host (§10), and an
offline period queues work rather than losing it (§11).

Two things worth setting deliberately for an agent workspace:

- **`direction`**. A bot that proposes rather than commits wants
  `--direction pushOnly --lane worktree`, which publishes to a generated branch
  and opens a pull request instead of touching the base branch (§7).
- **`excludes`**. Agent tooling leaves scratch files around. The built-in tier-0
  set covers editor and download conventions but not your build outputs.

## 16. Security posture

- Credentials live in the OS keychain (or, headless, a `0600` file). Everything
  gitoxide drives — fetch and the first clone — takes them through a
  programmatic callback, so no helper subprocess is involved.
- **Push is the exception**, because it shells out to `git` (§1). It runs with
  the inherited `credential.helper` chain **cleared** and a helper of keeper's
  own that answers from the environment, never from the argument vector. The
  clearing is the security-relevant half: without it git falls through to
  whatever the OS store holds for that host, and keeper would push as an
  account the profile never named. A profile with no credential fails as
  unauthenticated rather than borrowing one — and for the same reason, a
  credential you have working in `git` alone will *not* be picked up here.
  Store it against the profile.
- SSH remotes delegate entirely to your own `ssh` binary, agent and config —
  including the LFS credential, which keeper obtains by running
  `git-lfs-authenticate` over that same ssh connection (§8). Keeper never reads a
  private key, and the token that command returns is held in memory for minutes,
  never written to `sync.db` or any log. The ssh call is made with
  `BatchMode=yes` and prompting disabled, so it fails rather than waiting for a
  passphrase nobody is there to type.
- **The profile's own token never leaves the host the profile named.** An ssh
  remote's server answers the handshake with the address of its LFS API, and it is
  free to name a different host (§8). A `Bearer` the server minted is spent
  wherever it points — it is the server's own credential, scoped by the server.
  Your stored token is not: it is attached only when the named host matches the
  ssh remote's host, so a compromised or merely misconfigured forge cannot use the
  handshake to redirect your keychain secret somewhere else.
- Every configured remote is a **disclosed egress destination** — disclosed in
  [egress.md](egress.md), which the release workflow diffs against the previous
  tag, per profile and including the LFS endpoint an ssh remote's server names.
  Note the boundary honestly: Settings → About renders the *app's* live egress
  list, and that list is computed from your signed-in Matrix accounts plus the
  update endpoint — folder-sync remotes are not in it. What keeps them from
  drifting is the release diff, not that view.
- Logs carry ids, hosts, paths and byte counts — never credentials, never file
  content.

---

## 17. Troubleshooting

**`doctor` first.** It reports git's presence and version, each profile's path
and writability, removable-volume presence, inotify limits, journal depth and
free space, and exits non-zero when something is genuinely wrong.

| Symptom | Cause and fix |
| --- | --- |
| Every sync surface is missing | No usable `git`. Install git ≥ 2.42. |
| A file never syncs | Check tier 0 — is it `*.part`, `~$…`, inside a `.download` package, or matched by a profile exclude? |
| A file syncs late | It is settling. Large files written slowly wait for the quiescence window, up to the 60 s ceiling. |
| `…sync-conflict-…` files appeared | Both sides changed the same file. Both revisions are kept; delete the one you do not want. |
| Profile says *drive not connected* | The volume marker is absent. Re-attach the drive; nothing was deleted. |
| A new removable profile stays *drive not connected* | Its folder is missing, or it is on this computer's own disk. Keeper will not mark either (§6): create the folder on the drive, or clear `removable`. |
| *A different volume is mounted at this path* | Another drive is where this profile's own drive should be. Nothing is synced either way until the right one is attached. |
| Authentication rejected, but `git` works in that folder by hand | Keeper uses the credential stored against the profile and nothing else — plain `git` is reading your OS credential store, which keeper deliberately ignores (§16). Add the token to the profile. |
| Watch mode misses changes on a network mount | inotify/FSEvents do not work on many network and FUSE mounts. Enable polling for that profile. |
| `Too many open files` / watches exhausted | Raise `fs.inotify.max_user_watches`. One watcher is used per profile, not per folder. |
| LFS upload restarts from zero | Expected. The `basic` adapter has no resumable upload. |
| Resume fails on an object above 2 GiB | Forgejo parses range offsets as 32-bit. Keeper restarts the transfer instead. |
| A large file's pointer is on the remote but its content is not | For commits and merges keeper makes, fixed: the push waits for its objects (§8). For a commit that already exists, keeper heals the download when the bytes are in this folder's history (*Restored from history* in Activity) and otherwise names the file and the device that published it — get the bytes from that device (its **Recheck all files** re-uploads what its store holds). If the file's row offers **Retry**, the upload is parked and that is the button. If there is no unit at all (the commit was made by hand, or predates 0.6.4), the only route is to change the file and let keeper commit the new revision, which queues a fresh upload. |
| *Publishing is on hold until this folder's large files reach the remote* | Not a failure. An upload has not landed yet; the next sync pass that finds nothing outstanding releases the push. If an upload has stopped, the folder says *Publishing is on hold until `<file>` reaches the remote, and its upload stopped: …* — fix what it names, or press **Retry all stopped**. An upload the signed-out account stopped is re-armed on its own once you sign in again (§8). |
| Every large file fails on an `ssh://` remote although `git push` works | The LFS API is HTTPS even when git is ssh. Keeper asks the server for a credential with `git-lfs-authenticate` — if that is refused, the file's row quotes the server's own words. `Unknown git command` or `LFS Server is not enabled` means LFS is switched off on the forge. If the server answers but the transfer is rejected as unauthenticated, check whether its `href` names a different host from your ssh remote: keeper will not send that host the token you stored for this profile (§8), so such a server has to mint its own. |
| Large files never arrive on a pendrive or other path remote | Fixed: objects are copied between the two `lfs/objects` stores (§8). A transfer that ran while the drive was absent is deferred, and reattaching the drive releases it on the next pass; one that already parked needs **Retry** on the file's row. |
| History is growing fast | git keeps every revision. Run `git gc` on the repository, raise the LFS threshold, or exclude churning files. |
| `status failed: … Process handshake with command … "git-lfs filter-process" … failed to fill whole buffer`, over and over | A `git lfs install` on this machine wrote an `lfs` filter driver into your global `~/.gitconfig`, and until 0.8.9 that driver hid keeper's own and failed every `status` (§8). Fixed from 0.8.9 — update. On an older build, `git config --global --remove-section filter.lfs` (keeper needs no `git-lfs`), then **Sync now**. |

Enable **Settings → Advanced → Debug logging** for on-disk logs
(`~/Library/Logs/keeper/keeper.log` on macOS, `$XDG_STATE_HOME/keeper/` on
Linux). Warnings and errors reach that file whatever the toggle says, and that
includes the main window's own: a render error the frontend could not handle shows
*keeper hit an error and stopped drawing this window.* with **Reload the
window**, and is written to the log as `frontend error:` with its stack and
component stack (at most 20 distinct errors per window load).

---

## 18. Current implementation status

> Since story 120.4 this section covers git-synced folders only; tgdrive and neuradrive are
> `keeper-files` drives (see the note at the top).

This document describes the designed behaviour. As of 2026-09-09 the engine and
the `keeper-syncd` daemon implement §§1–8, §10, §11 and §13, and prove them
with tests that drive real `git` against `file://` remotes — including a full
LFS round trip (upload, peer clone, download, materialize) against an
in-process LFS server, the conflict matrix of §5 (`tests/conflict_matrix.rs`,
every case ending with rc 0 and no `MERGE_HEAD`), and the offline transitions
of §11 against real sockets. **What is not proven in the repository:** a run
against a live Forgejo (story 31-4, still open) and the review-lane pull
request, which has no automated test. Virtual files (§9) are real and exercised
end to end: the excuse the policy gives `verify`, the `ls-files` inventory,
`materialize` on demand, the row states with the sentences and glyphs that
carry them, `pin`/`unpin`, and the release deadline a materialized row counts
down. A counting row needs an unpinned row, a non-zero `releaseTtlMs`, content
the remote is known to hold — for bytes this clone authored, a `synced_at_ms`
that is not NULL — and a folder that authorizes that path to stay away:
`lfsMode = pointerOnly`, or the default `materialize` with the folder's own
policy resolving the path to virtual, a bare `virtualOverBytes` floor included
since story 56.16. A row whose folder keeps it answers with a word and no
instant instead; a row on a machine that cannot see open files answers
**Held** and names the platform (Epic 70). **Tasks (§14) are real** as of
2026-08-31 — the record, the dialect, the due-gate on each host's existing tick,
the seven CLI verbs with their exit taxonomy, the release task's three modes, the
sync task's governance over a folder's own pacing, the three-way missed-window
policy with a recorded outcome for the two settings that decline a window, the
⌘8 view (create, edit, forget, the run report, the run history, and the
read-only *Paced* rows), the systemd timer pair, and since Epic 70 the `gc`
kind, seeded weekly for every desktop folder. Two parts are not reachable
everywhere:

- **Releasing content (§9), on macOS and Windows.** `dehydrate` and the release
  sweep are implemented, covered by tests, and **live on Linux**: the daemon and
  the desktop app there both answer the open-file question from `/proc` by inode
  identity, so a folder that authorizes something really does release. What
  gates reaching that question is the folder's policy and not its mode alone —
  `pointerOnly` passes always, `materialize` passes for the paths its policy
  authorizes, a bare `virtualOverBytes` floor included since story 56.16, and
  only a folder that authorizes nothing at all is refused `AlwaysMaterializes`
  before the question is reached. macOS and Windows still cannot answer that
  question without racing, so both refuse `OpenUnknown` there — now **before**
  any hashing or any call to the server, and the row says `Held` rather than
  counting down. Nothing releases content on a macOS or Windows machine until
  that platform can answer the question (Epic 69, story 69.3, is the answer).
- **A packaged background host, on macOS.** Tasks (§14) run there only while the
  desktop app is running: a `keeper-syncd` binary is published for macOS and its
  one-shot verbs work, but keeper ships no launchd agent, so nothing starts
  `watch` and nothing triggers `tasks run` unless you write a `cron` entry
  yourself. On Linux both the daemon and the shipped timer pair are real hosts,
  and both need `loginctl enable-linger` to survive logout.

## 19. Measured envelopes

Measured on a release build, Linux, AMD Ryzen AI 9 HX PRO 370, local disk, with
a `file://` remote so the numbers reflect the engine rather than a network.

| Scenario | Result |
| --- | --- |
| 100 000 files / 393 MB — first pass (scan, gate, commit, push) | 19.9 s, peak RSS 69.6 MiB |
| 100 000 files — steady state, nothing changed | 0.76 s, peak RSS 60.7 MiB |
| 2 GiB single file — adopt, clean to a pointer, store | 1.8 s, **peak RSS 17.5 MiB** |

The last row is the one that matters for the design: a 2 GiB object is handled
in about 17 MiB of memory, roughly a 120:1 ratio. That is the difference between
LFS streaming the content and gitoxide buffering it, and it is why §8 makes LFS
mandatory rather than optional.

**The reference folder** is the owner's, and it is larger than the table: 155 626
index entries, a 26 MB index, ~450 GB on disk of which 72 641 paths are LFS
pointers, 181 210 packed git objects in 1.02 GiB, on a USB APFS volume. There a
full-tree walk costs p50 1.1 s, p90 5.3 s, and 61 s under I/O contention from a
recording; that walk is Θ(entries), not bytes — one `lstat` per index entry, one
SHA-1 over the index (dropped by `index.skipHash`, which keeper writes), and on
macOS two case-folding tables of every path. The number that matters is
therefore **how often** it runs. Before Epic 70 the folder was walked up to 666
times an hour while a recording wrote into it, because a 1 Hz status poll ran an
unclaimed full walk and every watcher event forced another. Since Epic 70 an
event-driven pass walks only the paths the watcher named (as include pathspecs;
the whole tree on overflow or on the daily sweep — on a
case-insensitive volume gix still visits every index entry but rejects each
unnamed one by a string match before any `lstat`, which is the cost that
dominated), a wake for a path
the gate already holds does not walk at all, event-driven walks are floored at
`min(settle, 5 s)`, the live-watcher backstop is one hour, and the remote is
polled on its own five-minute clock rather than on every scan. The owner's
rule (2026-09-09): a change of ours is committed seconds after the watcher sees
it and a peer's change arrives by the remote poll, so nothing walks the tree on
a clock oftener than hourly, and the directory sweep and the footprint sweep run
once a day, and `gc` weekly. The requirement
is NFR-61: under continuous single-file write a folder costs at most one
full-tree walk per minute. The measured before/after on that folder is in
`_bmad-output/implementation-artifacts/spec-70-8-the-record-and-the-gates.md`.

`core.fsmonitor`, `core.untrackedCache` and `index.version=4` are **not** worth
setting on a keeper-managed repository (§21 has every cadence): gitoxide reads those index extensions
and never consults them, and keeper's own stat write-back rewrites the index
without them, so a cache a user enables for foreign `git status` is deleted on
the next pass and a v4 index is written back as v2. keeper's watcher is the
fsmonitor; it feeds the walk directly.

## 20. Deliberate limitations

- **The daemon's update is checksum-verified, not signature-verified.** It
  proves the bytes arrived intact from the URL it asked; it does not prove who
  published them. The desktop app verifies a minisign signature and is the
  stronger of the two. Closing the gap means shipping a signing key to a
  binary that is frequently the only thing installed on a machine, which is a
  decision worth making deliberately rather than by default.
- **Only `linux-x86_64` and `macos-aarch64` binaries are published.** Other
  targets build from source. `update` names the asset it looked for rather than
  failing vaguely.
- **`update` never runs on a timer, and never restarts the daemon.** Both are
  deliberate; see §13. It is also **not a task kind and never will be** (§14):
  keeper does ship a timer unit now, and `update` is precisely the one verb it
  can never be pointed at.

1. **No content merge.** Divergent text files produce conflict copies, not a
   three-way merge.
2. **No resumable LFS upload.** It does not exist in the protocol.
3. **Sparse checkout does not reduce LFS traffic.** Use `pointerOnly` and
   `subpaths`.
4. **macOS has no open-writer veto** (see §4).
5. **A `git` binary is required** (see §1).
6. **No history rewriting.** Sync churn grows a repository; since Epic 70 a
   weekly `gc` task repacks it, but shrinking *history* — including the blobs
   that were committed above today's threshold before a rule existed, which
   the daily anomaly counts — is a destructive operation keeper will not
   perform on its own. `lfsPruneLocal` is not this: it releases *local object
   copies* the remote confirmed it holds — an upload that completed, or an
   audit's per-object answer, recorded as `synced_at_ms` (§8) — on a pass that
   moved an LFS object or hourly, and never touches history. An object with no
   such record is never released.
7. **A virtual file looks like ~130 bytes to everything else.** `ls -l`, `du`
   and third-party applications see the pointer text rather than the content's
   size, and there is no filesystem virtualization on any platform — a closed
   question on macOS and a deferred one on Linux (§9; `docs/decisions.md` D-2).
8. **One object per LFS round trip.** The batch API allows a hundred objects
   per request and keeper asks for one; a first materialize of a hundred
   thousand objects is a hundred thousand round trips, bounded by latency, not
   bandwidth. Recorded, not fixed (review 2026-09-08, F-LFS-4).
9. **Every desktop clone is full.** Nothing is shallow or partial on a Mac; a
   fresh clone pays the whole history and all heads. A phone is the exception:
   its first clone or fetch is one commit deep (`PHONE_FIRST_FETCH_DEPTH`,
   `docs/ios.md`), and its history starts there. Two clones of one remote on one machine
   share nothing and cannot reach each other while the remote is down.
10. **A foreign `.gitattributes` rule other than `filter=lfs`** (`text=auto`,
    `ident`, another filter) is not applied by keeper's staging, so a path
    under one reads as modified on every walk. keeper writes only `filter=lfs`
    rules; the trigger is a rule a person or a peer commits.
11. **The git store's per-commit cost is the tree, not the change.** Every
    commit rewrites the index and every directory's tree object. Seconds on the
    reference folder; proportional to directories, not to what changed.

## 21. Everything keeper does on a clock

One table, so the question *"why did keeper just do that, and how often will it"*
has one answer. Every row is a **cadence** (the ordinary case is event-driven and
listed first), every row logs **one line** when it runs — grep the log for the
quoted text. Most rows are engine pacing, not tasks; the exceptions are labelled
as §14 tasks, including keeper's host-wide proposals and per-folder gc. The read-only
*Paced* rows in ⌘8 still show the projected work that concerns a folder.

The rule behind the numbers (the owner's, 2026-09-09, after Epic 70): a change
of ours is committed seconds after the watcher sees it and a peer's change
arrives by the remote poll, so **nothing walks the tree on a clock more often
than once an hour**, and the thorough passes run once a day.

| what | why it exists | what it does | when | log line | where |
| --- | --- | --- | --- | --- | --- |
| **watcher** | the way a local change is found | FSEvents/inotify events, 500 ms debounce, tier-0 exclusion, the wake floor; the paths are kept for the walk | continuous while the folder's volume is attached | `folder watch armed` once; events are not logged | `watch.rs`, `Engine::fold_watch_events` |
| **scan pass** (event-driven) | commit what settled | a walk of the paths the watcher named (`:(literal)` include pathspecs), the stability gate, LFS staging, the commit; a `Push` is queued if anything was committed or the branch is ahead | a wake, once the gate's settle window (5 s; 10 s on removable media; 60 s ceiling) has run out; at most one wake-driven walk per `min(settle, 5 s)` | `scan pass reason=wake` / `reason=settle`, then `status walk finished caller="commit" included=N` | `scan_due`, `scan_and_enqueue`, `WalkPolicy::include` |
| **scan pass** (backstop) | an event the watcher dropped | the same pass over the **whole index** (every entry `lstat`-ed; no directory walk — a path the gate holds that git does not carry is `lstat`-ed by the pass itself, §4) | every **1 h** while the watcher is live (`LIVE_WATCH_BACKSTOP_MS`); every `pollIntervalMs` (default 15 s) when it is not — the cadence the degraded-watcher warning names | `scan pass reason=paced`, `status walk finished … included=0` | `scan_is_due`, `LIVE_WATCH_BACKSTOP_MS` |
| **untracked sweep** | a file that appeared while nothing was watching | the walk also reads every directory (`find_untracked`), so a path git has never seen is found; a live watcher's `Create` event buys the same walk at once, so this is only for what it missed. After `untracked=N` the paths it found are held by the gate, and the gate's second look at each of them is the next commit-leg pass's own sample: the pass lists the held paths its walk did not report and the index does not carry (one probe of the index), gives each git's own exclusion (`.gitignore` and nested repositories, which a path held since before the rule was written has not had) and `lstat`s it itself, so a held path git has never seen costs two stats per pass (§4), never a directory walk — a settled one is committed, a moving one stays held, a gone or ignored one is forgotten, one the pass cannot stat stays held with a `warn`. The same sample covers a restart between the two looks, whichever leg walked first, because `file_state` carries the episode and the pass seeds the gate before it looks | every **24 h** (`UNTRACKED_SWEEP_INTERVAL`), on the first pass of a run, and on every pass with no live watcher; the watcher's own 24 h rescan event rides the same clock | `untracked sweep: this walk reads every directory`, then `status walk finished … untracked=N`; the second look logs nothing of its own — `status walk finished … untracked=0 included=N` is the narrowed walk it rode; `a held path is one git ignores …; forgetting it` / `… now lies inside a nested repository …; forgetting it` (info, `path=`) for one the exclusion drops; `a held path the walk did not report could not be stat'd; keeping it held until it can be` (warn, `path=` and `err=`, once per pass) for one it cannot judge; `the gate holds paths the walk did not report and the index cannot be read …; sampling every one of them` (warn, once per pass) when the index probe fails — which the commit leg can only reach by a race, since its walk read the same index a moment earlier and would have failed the pass first | `walk_policy`, `Engine::paths_for_the_second_look`, `watch::DEFAULT_RESCAN_INTERVAL_MS` |
| **remote poll** | a peer's change | one fetch of `refs/heads/<branch>` (a single HTTPS request when nothing moved), then fast-forward, or §5's merge | a paced `Pull` becomes **eligible to be queued every 5 min** (`REMOTE_POLL_MS`) for an enabled, pulling folder that no `scheduled` sync task governs, while the desktop app's or `keeper-syncd`'s supervisor runs. Checked on every tick: a tick with no walk due queues the paced pull itself, so a quiet live-watcher folder no longer waits for the **1 h** scan backstop; a scan pass asks too when the window is open. Not queued while a `Pull` is already running (in any supervisor sharing `sync.db`) or parked — a parked pull waits for a person's retry. A commit or a named wake asks at once; `wake_now` and *Sync now* also bring it forward. A governed folder follows its task's schedule (§14). The phone runs no supervisor: it syncs on open, foreground and refresh | `remote poll queued reason=paced|wake|push owed`, `remote poll not queued: a pull is already running or parked`, then `remote polled: up to date` / `the remote branch moved` | `tick_profile`, `scan_and_enqueue`, `queue_remote_poll`, `queue_paced_pull`, `db::enqueue_paced_pull`, `do_pull` |
| **push** | publish what was committed | `git push` of the working branch, held while any LFS upload is outstanding | a journaled unit, drained on the tick after it is queued; retried with backoff | `committed profile=… files=N`, then `pushed branch=… commits=N` | `do_push` |
| **LFS transfers** | the objects a commit or a pull needs | one upload/download per queued unit, verify-after-upload, resume on download | journaled units, drained as they are queued | `materialized LFS content`, the transfer's own lines | `do_lfs` |
| **LFS prune** | the second local copy | release local objects the remote **confirmed** holding (`synced_at_ms`) whose content is in the worktree | on a successful pass that moved an LFS object, or the hourly release look (`RELEASE_LOOK_EVERY_MS`) | `lfs prune: nothing to release` / `released local LFS objects the remote is known to hold` | `mark_synced`, `prune_lfs_store` |
| **release sweep** | virtual files: let content go after its window | §9's sweep over the ledger, budgeted (32 objects / 1 GiB per pass), every refusal `dehydrate` has | on the success edge, at most once an **hour** per folder (`RELEASE_LOOK_EVERY_MS`); a `release` task can veto or drive it (§14) | `release sweep released=N` / `the release sweep did not finish this pass` | `release_expired`, `release_is_due` |
| **ledger ageing** | the `materialized` table does not grow forever | delete rows released more than 90 days ago | on the same success edge | `forgot ledger rows released more than ninety days ago` when any went | `age_out_materialized` |
| **scratch sweep** | an interrupted transfer's leftovers | delete `.git/lfs/tmp` and `incomplete/` entries older than an hour | every **24 h** (`SWEEP_EVERY_MS`) | `scratch sweep found=N removed=N` | `sweep_scratch_if_due` |
| **helper look** | a `filter.lfs.process` helper another git left waiting | one `read_dir` of `.git/lfs/helpers/` and one `try_lock` per marker: an unlocked marker is a dead helper's leftover and is removed; a locked one idle ≥ 30 min (`STUCK_HELPER_IDLE`) is a stuck helper — counted, and the oldest named with its idle time, its git and the process that ran that git (a `ps` walk up the parent chain, only then, bounded to 10 s); a marker whose lock cannot be tried is placed by `ps -p` instead and reported as skipped; one sticky warning per onset, retired when none remain; **never killed** — it belongs to a git keeper did not start | every **1 h** (`HELPER_LOOK_EVERY_MS`), and the first tick of a run | `helper look alive=N stuck=N removed=N skipped=N`, and the `anomaly:` line when stuck > 0 or skipped > 0 | `look_at_helpers_if_due`, `LfsStore::look_at_helpers` |
| **footprint sweep** | say what history carries as plain blobs above today's threshold, and whether a control file is pointer text | one `lstat` per tracked path — or, when HEAD and the threshold have not moved since the last one, the remembered numbers with no walk | rides the scratch sweep, every **24 h** | `footprint sweep files=N bytes=N measured=true|false`, and the `anomaly:` line when files > 0 | `report_blobs_over_threshold` |
| **`gc`** (a §14 task) | the object store stays packed | `git gc --quiet` in a quiet window (the folder's reservation and its walk claim) | seeded **`every 7d`** per desktop folder (`gc-<id>`); editable and deletable like any task | the task's run line (`task … outcome=…`) and `loose_before=… loose_after=…` | `perform_gc_task`, `db::seed_gc_task` |
| **`sync` proposal** (a §14 task) | make the host's scan schedule visible and editable | full sync passes over enabled folders when enabled; governs the paced scan through §14's rule | one host-wide row offered disabled at **`every 1h`** | the task's run line | `perform_sync_task`, `db::seed_clock_tasks` |
| **`verify` proposal** (a §14 task) | offer a remembered verification schedule | read-only verification of enabled folders when enabled, distinct from cleanup | one host-wide row offered disabled at **`every 7d`**, a proposal rather than a pre-existing engine cadence | the task's run line | `perform_verify_task`, `db::seed_clock_tasks` |
| **notes cadence** | a note is committed soon after you stop typing and pushed soon after | `commit` asks the engine to look now (`wake_now`); `push` is one `sync_once` | commit **2 s** after the last edit (`commitIdleMs`); push **30 s** after the commit (`pushIntervalMs`), or at once on blur where `pushOnBlur` is set | `notes cadence: commit — …` / `notes cadence: push — …` | `notes_vault::dispatch_cadence` |
| **recordings push** | a finished recording reaches the remote | one push pass, on the policy the folder carries | `sessionEnd` (or the policy's other triggers) | `published this folder's recordings` | `push_recordings_if_due` |
| **recordings reconcile** | the recordings index says what the folders say, including what keeper did not see happen (a session moved or copied by hand, a copy that arrived by pull, a drive plugged in later) | one rebuild of every recordings root from its manifests (`archive.db` is a cache of them); a session id under two roots goes to the copy whose `manifest.json` changed last; the time it landed is stored as `recordings.last_reconcile_ms` and the Recordings pane re-reads | a due-check on the app's 1 Hz tray tick (`ipc::recordings_reconcile_tick`, beside `account_ipc::daily_tick`; no clock of its own): **24 h** (`RECONCILE_EVERY_MS`) after the later of the last whole rebuild and the last ask, the launch counting as one (every launch rebuilds); deferred while a session records and run when it ends; *Reconcile now* in the Recordings pane's ⋯ asks at once | `archive rebuild: following every recordings root reason="a day since the recordings index last matched the folders"` (`reason="keeper started"` at launch, `reason="reconcile asked for in the Recordings pane"` by hand); the two-roots choice is `one session id under two roots; keeping the newest manifest` | `reconcile_due`, `run_recordings_index_rebuild`, `rebuild_from_disk` |
| **Pending list poll** (UI) | the Sync pane's *waiting* rows | an index-only walk, never the directories | at most once a **minute** while the pane is open (`POLL_WALK_MIN_INTERVAL`) | `status walk finished caller="poll"` | `Engine::pending` |
| **transient retry** | a unit that failed for a passing reason | the same unit again | exponential backoff, 2 s → 10 min, full jitter, no ceiling | `sync retrying` (once per attempt at `debug`), `sync offline` / `sync reachable again` once per edge | `reschedule_after`, `backoff.rs` |

Three things the table implies, stated so nobody infers the opposite:

- **A local change never waits for a clock.** The watcher, the settle window and
  the journal are the whole path from a saved file to a pushed commit; the hourly
  and daily rows exist for what the watcher could not see.
- **A peer's change is asked for every five minutes, not delivered within
  five.** Under the desktop app's or `keeper-syncd`'s supervisor, an enabled,
  ungoverned, pulling folder becomes eligible for a paced `Pull` every five
  minutes, checked on every tick and independent of the walk's hourly backstop.
  What can still delay the change: a tick that finds the folder reserved by work
  still running, an offline backoff with no unit due, an older backlog ahead of
  the `Pull` in the journal, a pull already running or parked, and the fetch's
  own duration. A folder governed by a `scheduled` sync task follows that
  schedule, and the phone syncs on open, foreground and refresh, not on this
  clock. On a quiet live-watcher folder the pull skips its pre-fetch commit, so
  asking buys no walk of its own; a pull that succeeds still runs whatever
  housekeeping a successful pass is due. `wake_now` is a look-now, not a
  fetch-now: it also opens the next walk over the whole index. Forgejo does not
  push to clients; a status query reports the last-known tip without forcing
  another fetch.
- **Every number here is a `const` or a profile field, and the log line is the
  proof it ran.** `grep 'scan pass' keeper.log | cut -c1-16 | uniq -c` is the
  walk cadence; a folder that walks oftener than this table says is a bug, and
  the line's `reason=` names the door it came through.

## 22. The read-only copy of a git-synced drive (story 118.4)

A drive kept in git (tgdrive, neuradrive) is also copied, by keeper-hq, into its domain's file manifest. Until that
drive's cutover git stays the truth: the domain announces `files_writes: shadow`, and keeper shows the copy as a
**separate, read-only root** beside the git-synced folder, never in its place. The git-synced folder and everything
this document describes about it are unchanged.

- **What it is.** The same files, listed from the domain's replica and opened from the device-local cache
  (`keeper-files`), named by their drive and labelled as the copy. A person who is not in the drive's domain sees no
  such root: discovery never names the domain to them.
- **How current it is.** keeper-hq imports git's newest commit on a schedule (daily) and records each run;
  `files.freshness` answers the commit time the copy shows ("as of") and the last run. Older than two cadence
  periods, the root says the copy may be out of date; after a failed run it says the last update failed. Both are
  decided in `keeper-files` (`readonly::freshness_vm`); the pane renders them.
- **Why it cannot be changed yet.** Every entry carries `writable: false` with the reason, decided in
  `keeper-files` (`readonly::write_verdict`) from `files_writes`: a change made to the copy would be overwritten by
  the next import or fork it from git. Change the file in the git-synced folder; the copy follows on its next run.
  At the cutover the domain turns `open`, the imports stop, and the copy becomes the drive.
- **Where it shows.** The Files pane lists each read-only root under the folders keeper syncs, as
  "`<drive>` · read-only copy" with a Read-only badge, its "as of" time, the stale or failed sentence and the reason;
  the phone lists it as a row beside the folders. A folder lists from the replica (`files_readonly_list`); a file is
  first brought into the cache (`files_readonly_get`, resumed from the bytes already on disk) and then shown from
  `keeper-hq-file://file/<domain>/<entryId>`, which serves only a cached body with a valid digest, with `Range`.
  No rename, move, delete, new-file or edit control exists on it. `keeper-cli files ls` with no drive named answers
  the same roots (`read_only_roots`).

## 23. A server keeps a folder too (story 119.6)

`keeper-cli files keep` holds one drive's pins as real files under a folder on a server, read-only, with the
engine the app uses (`keeper-files`' `Files::keep`); it links neither `keeper-core` nor `tauri`.

```sh
keeper-cli files --state <dir> --url <hq> --database <domain> --actor <id> --client <id> \
  --token-file <0600 file> keep --drive <drive> --folder <abs path> \
  --below 262144 --pin '*.md' --pin '*.txt' [--once] [--interval-ms 60000]
```

- **What it holds.** Every file smaller than `--below` bytes and every file a `--pin` rule (gitignore dialect)
  matches; nothing else has a file in the folder (decision 1: a virtual file has no file at its path). Never the
  reserved device-log drive (`.keeper-logs`, refused as `--drive`), and never an entry whose `files_entry_sources`
  names a source (ruling 56): each one the rules select is listed in `left_out` and in one `anomaly:` line per pass.
  A labelled entry the server refuses a grant for (`files.labelled`) is reported the same way. A held file whose
  entry is labelled since it arrived leaves the folder for keeper's own `left-out` beside its state (`--state`,
  outside the served tree, and only there: where one rename cannot reach it — another volume, or a sandbox that
  mounts the folder and the state apart — its bytes are copied in through the opened directories under a temporary
  name, flushed and renamed, and the original is removed only while it is still the file that was copied; else it
  stays and the pass lists it in `failed`. Nothing is ever placed in the served folder.), made or narrowed to 0700
  and owned by keeper's user, else nothing moves; never walked, under a fixed-length name of keeper's, its
  drive path in the `<id>.json` beside it (written under a temporary name and renamed, before the body moves; a
  partial note, or a note whose body is not there after a crash, is removed by the next pass, a body never):
  keeper's bytes are removed there only when their identity is unchanged after the open-file check and the folder
  is still bound as it was; anything else is kept there (`kept_aside`, `local_edits`).
- **It never uploads.** Its replica is opened to pull only: refused when it holds a commit to send or a blob queued
  for upload, or while another `files keep` holds the state (exit 2), and while open it writes nothing, sends no
  command, never sends a commit and uploads no blob, also one another program queues in the state meanwhile (its
  transport refuses every upload; that round fails and the blob stays queued for its writer). A pass touches only
  `--drive`, never another drive the state binds. A held file whose bytes are not the ones keeper put there is a
  local edit: kept, listed in `local_edits` and one
  `anomaly:` line per pass; when its path changes upstream it is moved beside it under the conflict name
  (`conflict_copies`) and the upstream version arrives. Every held file is reached from the handle the folder's
  binding is proven by, never through a link; a file no longer selected goes the way a delete made elsewhere goes
  (119.3: moved aside and judged, never while a program may hold it).
- **The token** comes only from `--token-file`, opened once and never through a link; a file its group or others may
  read is refused at start (exit 2). Neither argv nor any output carries it.
- **Restarts and moves.** A killed pass resumes a cut fetch from its bytes on disk and never fetches a completed file
  again. Stopped, the folder renamed on the same filesystem, and started with `--folder` at the new root, it adopts
  the folder (119.5's relocation) and fetches nothing. A bound folder whose identity is not proven (a mount gone, a
  folder replaced, a copied marker) is refused, never bound afresh: only `files folder` binds another. A held file is
  read again unless its size, mtime and inode are the ones recorded with its bytes and that record was taken at least
  2 s after the file last changed (a change in the same timestamp tick as keeper's own write could keep all three);
  so a freshly fetched file is read once more by a later pass. A writer that restores a file's size, mtime and inode
  is not seen, as in 119.3's write-back.
- **One pass per change.** Each pass prints one answer (one JSON line under `--json`); the next runs when the
  replica's rows change or `--interval-ms` passes. `--once` runs one pass: exit 0, or 1 when a fetch failed. Started
  while the server cannot be reached, each pass asks for the store again until it answers.
- **A dev container's fetch.** `keeper-cli files get --drive <drive> <path>` prints the cached file's path alone;
  `--token-file` reads the container's own identity from its secret file, and `--cache-bytes` states the cache's
  ceiling: the fetch's grant is held first, the least recently used bodies are then set aside — never one a
  program may hold or one whose entry is pinned, asked again for the whole set before any goes, and when what is
  left would not make room nothing goes — and the body is downloaded under that same grant; a download that fails
  (a renewal refused included) drops its partial download and puts the bodies set aside back as far as the
  ceiling allows (one that no longer fits goes; one missing is an error, never a silent restore). Capped fetches
  on one cache, from any thread or process, run one at a time: each holds one file lock
  (`sha256/.evicting/.lock`) from weighing through its download until it settles, so the weighing counts only
  what is on disk. A capped fetch asked for by the same thread while it holds that lock (a progress callback
  fetching again) is refused at once as `reentrant`, never left waiting for itself; the callback contract on
  `Files::get` forbids waiting on one from another thread. Each sets aside into its own `.evicting/<fetch>/`;
  what a dead process left there is removed by the next holder of the lock (and when the cache opens while no
  fetch runs). While a fetch runs, the disk
  holds at most the ceiling plus its one transfer. A body that cannot fit is refused with the space sentence. A
  labelled entry answers `left_out` (exit 2), cached or empty bodies included. Every cached body keeper
  hands out — `get`, a revision's bytes, a proposal's body, an approval's body, and a body the app's viewer reads
  through `keeper-hq-file://` — is first asked of the server for that reference's grant (no byte read): any refusal
  refuses it, and only a server that cannot be reached leaves the cache to answer. `serve` asks for its transfer
  again at each open until the server announces it, so a revocation made while the server was down is heard at
  the next open, and a credential the server refuses fails the open; `files get` fails on it too. The cache is not
  an access boundary: its bodies sit on the disk of the user keeper runs as. The empty body alone takes the
  server's not-found as its grant (the store holds no
  empty object).
