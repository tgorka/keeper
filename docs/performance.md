# Performance and reliability release gates

This is the canonical, sign-off-ready suite of keeper's performance and
reliability gates. It enumerates every hard PRD number (the NFRs and FR-48), maps
each to its threshold and its enforcement point (a CI test that fails the build,
or a release-checklist measurement a human records), and records the reference
hardware the numbers are stated against. A maintainer signing off a release
checks every row here.

For the release-time manual measurements CI cannot run unattended, see
[`docs/release.md`](release.md) → "Perf and reliability sign-off (SM-3)".

## Reference hardware

- **CI runner: GitHub `macos-latest` = Apple Silicon (`aarch64-apple-darwin`).**
  All CI-enforced gates below run on this runner, and every threshold is stated
  against an Apple Silicon baseline (it is also the only architecture keeper
  ships — see [`docs/release.md`](release.md)).
- **The runner is Apple Silicon, but not a fixed speed.** `macos-latest` boxes
  are shared, and the FTS gate saw the *same commit* pass at 150 ms and fail at
  266 ms on consecutive runs. NFR-2's measurement therefore measures the
  machine before it judges keeper: it times a yardstick scan (a full,
  non-indexed aggregate over the same corpus — same SQLite, same pages, none of
  the code under test) and scales its budget by how much slower this box is
  than the reference. The yardstick runs as a short window of two scans after
  every query of the set, interleaved with the searches, and only the windows'
  median against the reference sets the speed scale (floored at 1); nothing
  else is added to the budget. The search p95 itself counts every invocation.
  A round that misses its budget is repeated, up to three complete rounds, and
  the gate passes on the first that meets it. The retries are bounded
  tolerance of noise, not a separation of runner noise from product
  regressions: an intermittent regression can pass a round, and a machine that
  is noisy in every round fails. Every other gate stays absolute.
- **NFR-2 is enforced on the reference machine, not in shared CI** (owner
  decision 2026-12-07). A runner that stalls the process (a loaded VM, a noisy
  neighbour) fattens the search tail however the budget is scaled, so a strict
  p95 in shared CI either flakes or has to excuse tail latency it cannot
  attribute. The strict gate is an `#[ignore]`d test run on purpose on the
  quiet reference M1 (hesperia); shared CI keeps a coarse guard on the same
  measurement — see "NFR-2: reference run and CI guard" below.
- **NFR-2 reference: an M1 MacBook Pro** (macOS 26.5, `cargo nextest`, dev
  profile — the same unoptimised build CI runs), where the yardstick's median is
  **32 ms** and search p95 lands at 123–126 ms against the flat 200 ms. That
  32 ms is `REFERENCE_SCAN` in the gate. Hardware at or above reference speed is
  held to the unscaled budget; only a slower box earns proportional slack.
  The yardstick is calibrated within Apple Silicon: on an x86-64 Linux box it
  reads 2.7x slower while search is only 1.4x slower, so it over-grants there
  and either test is correspondingly loose. Acceptable, because neither CI nor
  the reference run uses one.
- Release-time manual measurements are taken on reference Apple Silicon hardware
  with a realistically seeded install (a 100k+-event archive; 1 and 5 configured
  accounts). Intel Macs are out of scope by design.

## Gate table

| # | Dimension (PRD) | Threshold | Enforcement point |
| --- | --- | --- | --- |
| NFR-1 | Cold start to interactive inbox | < 2 s (full) | **CI slice:** `src-tauri/crates/keeper-core/tests/cold_start_perf.rs::local_init_under_budget_at_100k_events` guards the deterministic offline **subset** (archive open + boot registry reads on a seeded ≥100k-event archive) under `LOCAL_INIT_BUDGET`. **Full figure:** release checklist (needs the webview + lazy per-account SDK activation). |
| NFR-2 | Offline FTS first results | < 200 ms p95 at 100k+ events | **Reference run (hesperia M1, by hand):** `src-tauri/crates/keeper-core/tests/archive_search_perf.rs::search_p95_under_200ms_at_120k_events` (`#[ignore]`, 120k-event corpus): `allowed = 200 ms x max(1, scan median / REFERENCE_SCAN)`, a flat 200 ms at or above reference speed; passes on the first of up to 3 complete rounds whose search p95 (every invocation) is under it. **CI guard:** `search_p95_coarse_guard_at_120k_events`, the same measurement held to 2x that budget — catches gross regressions only. See "NFR-2: reference run and CI guard" below. |
| FR-48 | Command palette latency | ≤ 100 ms at 10k chats | **CI:** `src-tauri/crates/keeper-core/src/palette.rs::latency_under_100ms_at_10k_entries` (10k-entry index). |
| NFR-3 | Idle memory | ~500 MB with 5 accounts, ~300 MB with 1 account | **Release checklist — measure & flag.** See the assumption note below; these budgets are **not** hard CI gates. |
| NFR-8 | Crash safety (zero lost persisted events on kill) | Zero previously-committed rows lost; `PRAGMA integrity_check` = `ok` | **CI:** `src-tauri/crates/keeper-core/tests/crash_safety.rs` (real SIGKILL of a writing child for archive ingest, outbox insert, and settings write). |
| NFR-6 | Bridge-health drop reflected + notified | ≤ 60 s | **CI (logic):** the immediate disconnect-**notice** path in `src-tauri/crates/keeper-core/src/bridges/health.rs` (`disconnected_notice_flips_immediately_*`, `aggregator_notifies_once_on_transition_into_disconnected`) flips state with no debounce and notifies once. **No hard ≤ 60 s CI gate** covers the *silent-drop* (liveness-tick) case — its worst case can exceed 60 s (see below). **Live end-to-end:** release checklist. |
| NFR-22 | Segment handover gaplessness | Concatenated manifest PTS bounds monotonic; no boundary gap/overlap > one frame (`P = 1/frameRate`) | **CI:** the `keeper-rec` concat gate (`tools/keeper-rec/Tests/keeper-recTests/ConcatAssert*.swift`, Story 17.4) in the `recording` job — asserts per-boundary `ptsStart(k+1) − ptsEnd(k) ≈ P` from the session manifest's host-clock bounds plus intra-file PTS monotonicity via `AVAssetReader`, on fixtures generated on the runner (extends AD-21's measurement-hook discipline; negative controls prove the check is non-vacuous). |
| NFR-4 | Opening a conversation (chat switch < 150 ms) | First batch before any server read; a window that draws next to nothing fills itself in Rust | **CI (ordering, story 102.6):** `src-tauri/crates/keeper-core/src/timeline/open_tests.rs` — the first batch is sent while the header's server search is held; a window of claim renewals fills itself page by page and stops at 10 drawn items; a window that draws enough asks no page; a failed page is said once; a stalled page fails at its deadline; a window unloaded by a limited sync after reaching its start fills again; a Retry and "Load earlier messages" page on until something older shows; the header's search never meets a page of pagination (R509, R510). **Live (`#[ignore]`, delectra Synapse):** `tests/agents_matrix_live.rs::an_agent_room_behind_claims_shows_its_last_message_at_once` (220 claims after the last message, restarted warm cache: shown < 500 ms) and `::an_open_room_keeps_its_window_through_a_burst`. **Release checklist:** open timing on hesperia's agent rooms. |

All CI-enforced gates except NFR-22 run inside the existing required
`Rust (fmt, clippy, test)` cargo-nextest job — there is no separate perf CI job,
so a regression fails the same required check that already runs the 120k FTS
gate. NFR-22 runs in the `recording` job (`swift test` via
`scripts/test-keeper-rec.sh`), which `docs/release.md` lists among the required
status checks.

## NFR-2: reference run and CI guard

NFR-2 (search p95 < 200 ms at 100k+ events) is enforced by a reference run, not
by shared CI. Both tests below take the same measurement (120k events, 9 query
shapes on both honor-deletions paths, 10 sweeps = 180 invocations per round, the
p95 over all of them, best of 3 rounds) and print one machine-readable line per
round:

```text
nfr2-search gate=reference round=1 pass=true p95_ms=124.100 speed=1.020 allowed_ms=204.000 budget_ms=200 factor=1 …
```

- **Reference gate — `search_p95_under_200ms_at_120k_events`** (`#[ignore]`).
  NFR-2 as written: p95 < 200 ms x speed. Run it on the quiet reference M1
  (hesperia), with nothing else heavy running, from `src-tauri/`:

  ```sh
  cargo nextest run -p keeper-core --test archive_search_perf \
    --run-ignored ignored-only --no-capture
  ```

  The `nfr2-search gate=reference` lines are the record; a release needs a
  passing one for its revision (`docs/release.md`, SM-3).
- **CI guard — `search_p95_coarse_guard_at_120k_events`** (default run, the
  required `Rust` job). p95 < 2 x 200 ms x speed. It catches only a gross
  regression: 400 ms added to every search fails it. It does **not** catch a
  regression that keeps the p95 under twice the budget — at reference speed a
  p95 between 200 and 400 ms passes CI and fails only the reference run (250 ms
  added to every search, or to one search in ten, lands there). It was
  measured not to flake under a process frozen for 150 ms every 300–500 ms.

## Cold-start honesty (NFR-1)

"Cold start to interactive inbox" spans Rust init **and** webview render + lazy
per-account SDK activation (which needs the Keychain + network). The full 2 s
figure is therefore inherently a release-time measurement on reference hardware.

The CI gate (`cold_start_perf.rs`) deliberately guards only the one boot cost that
scales with archived data: opening a large WAL `archive.db` (idempotent
schema/migration/FTS-exists path) plus the registry reads a cold boot performs
(`list_accounts` + a couple of `get_setting`s) on a seeded ≥100k-event archive. It
is documented and named as a **subset** guard — never presented as the full
cold-start number. This mirrors how stories 11.1/11.2 wire a partial gate in CI
and leave the full validation on the release checklist.

## Seeded 100k+-event corpus

Both the FTS gate (120k events) and the cold-start slice (100k events) seed a
corpus **over** the epic's 100k-event threshold by bulk-inserting in one
transaction and populating the FTS index once via the external-content `'rebuild'`
command (measuring query/open latency, not build throughput). This satisfies the
"enforce at the 100k+ corpus" requirement for both NFR-1's slice and NFR-2.

## Crash safety (NFR-8)

`crash_safety.rs` performs a **real OS process kill**, not an in-process `drop`. A
child re-invocation of the test binary (via `std::env::current_exe()`, gated by
the `KEEPER_CRASH_CHILD` env var so a normal `cargo nextest run` never recurses)
writes committed rows in a loop and prints + flushes `committed <id>` after each
commit. The parent reads those ids, `child.kill()`s the child (SIGKILL on Unix —
no `unsafe`, no new dependency) while writes are still in flight, then reopens each
DB and asserts:

- every id the child reported as committed survives (torn final write: a
  not-yet-committed row may be absent, but no previously-committed row is lost),
- `PRAGMA integrity_check` returns `ok`,
- for the archive path, the FTS index stays consistent with the indexed bodies
  (no orphaned/missing index rows; the FTS `'integrity-check'` passes).

All three local write paths are covered: archive ingest (`archive.db`), outbox
insert and settings write (`keeper.db`), both WAL-mode.

**Scope.** This is NFR-8's scope — survival of a killed *process* (unclean-WAL
recovery), not power-loss/fsync durability. A process kill leaves the written WAL
frames and the OS page cache intact, so a re-opener on the same machine sees every
committed frame regardless of the SQLite `synchronous` level; proving power-loss
durability would need a barrier-dropping/OS-crash harness, which is deliberately
out of scope.

## Bridge-health ≤60 s (NFR-6)

The ≤60 s bar rides **Leg 1** — the bot's management-room disconnect **notice**,
which flips session state immediately (no debounce) and fires exactly one
notification. This is the path the CI logic tests in `bridges/health.rs` cover.

The liveness-**tick** leg (debounce `DISCONNECT_DEBOUNCE_THRESHOLD` = 3 × a ping
reply timeout of up to 20 s × a tick interval clamped to ≤ 60 s) is a slower
backstop for a *silent* drop; its worst case can exceed 60 s, so there is **no**
universal "liveness-tick ≤ 60 s" guarantee to assert. The authoritative
end-to-end induced-drop check (a live bridge session dropped and observed
reflecting + notifying within 60 s) is a release-checklist item, because the
impure `HealthMonitor` shell cannot be driven against a live bot unattended in CI.

## Idle-memory budgets — ASSUMPTION, needs owner confirmation

> **The idle-memory numbers below are ASSUMPTIONS, not confirmed hard gates.**
> NFR-3 is a **measure-and-flag** requirement: idle RSS is recorded at release
> time and flagged if over budget, but it is **never** a silent hard-fail, and
> these budgets must be **confirmed by the project owner** on reference hardware
> before they can become enforced gates.

| Configuration | Assumed idle-memory budget |
| --- | --- |
| 1 account | ~300 MB |
| 5 accounts | ~500 MB |

Measuring idle memory requires a live session with the webview running, so it
stays on the release checklist ([`docs/release.md`](release.md)) rather than in
CI. Until the owner confirms these budgets against measured reference-hardware
numbers, treat them as targets to record against, not thresholds that fail a
release.

## keeperd at idle (story E03 S1, E03-REQ-14)

keeper's background service measured under its own systemd user unit, idle for 10 minutes with the wire
on (`wire.enabled=1`, `state=catalogue`), no client connected and no window. The spine's target (KD/AD-12
operational envelope) is ≤ 60 MB RSS and no wakeups beyond replica sync timers.

- **Where:** nixarchy-vm `hyprland` template (1 vCPU, 3.9 GiB, NixOS, software-rendered Hyprland as a
  user service with a uwsm-like session target), 2026-12-20 03:43–03:53 UTC. The host (asteria) carried a
  load average of 15–27 from other builds during the run.
- **Binary:** the release `keeperd` of keeper `daemon/d3-1-linux-login` (base `c054f31d`, uncommitted
  changes), started by `keeperd.service` as `keeperd --service`.
- **Method:** `/proc/<pid>/status` `VmRSS`/`VmHWM`, and voluntary plus non-voluntary context switches summed
  over `/proc/<pid>/task/*/status`, five seconds after the start and 600 seconds later
  (`keeper-cli app health` answered `serving` before and after).

| Figure | At start | After 10 min idle |
| --- | --- | --- |
| RSS | 12 332 kB | 12 332 kB (peak 12 352 kB) |
| Threads | 2 | 2 |
| Context switches (all threads) | 1 325 | 7 319 |

RSS stays flat at about 12 MiB, well inside 60 MB. Wakeups are **about 10 per second** (5 994 switches in
600 s). keeperd holds no replica yet (E05), so they are not sync timers. They come from the wire's switch
poll, which reads `wire/state.db` every `SWITCH_POLL` (200 ms, `keeper-wire/src/switch.rs`, story E02 S2)
so that a switch in Settings takes effect within one poll. That is over the spine's "no wakeups beyond
replica sync timers": flagged, not a gate. The fix belongs to the switch, not the unit: a notification
from the settings operation that writes it instead of a poll. The 1 vCPU guest gives one tokio worker; a
host with more cores runs more idle workers but polls no more often.

**Re-measured after D2.3 (#777)**, which wakes keeperd's switch from the store's own writes and keeps only a
slow fallback read (`SWITCH_FALLBACK`, 5 s), on the same template and method, 2026-12-20 18:50:20–19:00:35 UTC
(615 s), with the release `keeperd` of `daemon/d3-1-linux-login` at `d0c4c0f0` from the tarball install
(`~/keeper-0.13.1`, the unit Settings writes):

| Figure | At start | After 615 s idle |
| --- | --- | --- |
| RSS | 15 320 kB | 15 364 kB (peak 15 444 kB) |
| Threads | 2 | 2 |
| Context switches (all threads) | 1 195 | 1 566 |

RSS stays flat at about 15 MiB. Wakeups fall to **about 0.6 per second** (371 switches in 615 s), from
about 10: the 200 ms poll is gone, and what is left is the fallback read and the runtime's timers. The
earlier flag is closed; a zero-wakeup idle would need the fallback removed, which is the switch's to decide.

## keeperd's memory after its rounds (story 5.10)

keeperd looks at every drive again and again: a round every 30 seconds or so, a write-back pass at least
every 60. Until story 5.11 (the section below) each of them could read the whole list of files of a drive with
a folder here, which for 175,000 of them took some 160 MB for a few seconds. glibc keeps what a thread freed in that thread's arena,
and there may be eight arenas a core. So the memory grew with every thread that had once done it, and with
the first questions of one letter on each: on a real computer from 1.5 GB after a start, the embedding model
included, to 3.0 GB, where it stayed.

The unit therefore says `MALLOC_ARENA_MAX=2 MALLOC_MMAP_THRESHOLD_=262144 MALLOC_TRIM_THRESHOLD_=1048576`.

- **Where:** a copy of that drive, no network, its folder read-only, a release build on Linux with glibc and
  16 cores, 2026-12-22. `RssAnon` of `/proc/self/status`, without the embedding model.
- **What:** 12 rounds one after another, 12 write-back passes on a thread of their own, then three times
  eight rounds at once, which keeperd never does.

| | as glibc does it | two arenas | two, and the thresholds | four, and the thresholds |
| --- | --- | --- | --- | --- |
| Before | 43 MB | 43 MB | 43 MB | 43 MB |
| After 12 rounds | 629 MB | 397 MB | 346 MB | 496 MB |
| After 12 passes more | 815 MB | 408 MB | 346 MB | 490 MB |
| At rest in the end | 1,168 MB | 415 MB | 359 MB | 664 MB |

On the real computer, with three drives of which this is the largest, `RssAnon` of the running service:

| After a start | as glibc does it | with the settings |
| --- | --- | --- |
| 7 minutes | 2,352 MB | 482 MB |
| 14 minutes | 2,652 MB | 481 MB |
| then, with the embedding model read | included above | 1,202 MB |

The model is read when it is first asked for, some 860 MB, and had been within seconds in the first case. The
rest of the difference, 1.4 GB, is more than the copy shows, as the window's own calls read there too.

What it costs, in the same setting: 160 usual searches take 0.3 to 0.5 s with and without it. 160 questions of
one letter, which find everything, take as long one by one, and eight at once 17 to 19 s instead of 7 to 11.
Passages are embedded as fast, within the noise of the machine, and the vectors are the same.

The model was suspected first and is not the cause: 1,200 passages of every length left it at 883 MB, 18 MB
more than when it was read. Nothing of this is needed on macOS, whose allocator has no such arenas; it was not
measured there. keeper's window without keeperd, which does the rounds itself, does not get the settings.

## What a round reads (story 5.11)

Since 5.11 a round and a write-back pass read the folders of a drive they ask about, and no longer its whole
list of files. What they decide is the same.

- **A write-back pass** compares the drive's folder here with the drive. It reads the folders the disk has and
  those of the files this device had, each once and before the disk is listed there
  (`keeper-files/src/live_tree.rs`). One question goes over all entries: the conflict copies, by their name.
- **Pin rules** are looked for in the folders a rule can match below (`10-notes/**`), and by name where a rule
  gives one (`_drive.toml`). A rule with a wildcard in its first folder or its name alone, and a size floor, still
  go through every folder: on a large drive, write rules that begin with a folder.
- **A release** asks each file's clock before what pins it.

Over a copy of a real drive of 175,000 entries in 18,000 folders with 1,533 files here, a release build on Linux,
2026-12-22, no network. The reports, the records and the files of both were the same, also after some thirty changes
to the folder.

| Once | Before | Now |
| --- | --- | --- |
| A round | 4.7 s of the processor | 0.2 s |
| A write-back pass | 4.8 s | 0.2 s |
| `RssAnon` of the process | 217 MB | 15 MB |

What still grows with the drive is one look at every entry's name: for the conflict copies in each pass, and in each
round for every rule that is a name alone. For this drive that is some 40 ms each.

The rounds were the larger part of the memory in the section before. The allocator's settings stay: questions of one
letter and the window's own calls read much at once too.

## keeperd at idle on macOS (story E03 S2, E03-REQ-14)

keeper's background service under its per-user LaunchAgent, idle for 10 minutes with the wire on
(`wire.enabled=1`, `state=catalogue`), no client connected and no window, measured by
`scripts/test-macos-launchagent.sh` (`KEEPER_IDLE_SECONDS=600`).

- **Where:** hesperia (MacBookPro17,1, Apple M1, 8 cores, 16 GiB, macOS 27.0 26A428), in its Aqua session,
  2026-12-20 ~20:01–20:11 UTC. The host carried other lanes' builds: load average about 80 at the start,
  under 10 at the end.
- **Binary:** the release `keeperd` of an ad-hoc `tauri build --bundles app` of keeper
  `daemon/d3-2-macos-launchagent` (`b0ddf454`, the merge of #778), started by a scratch copy of the bundle's
  agent (`dev.tgorka.keeperd.d32probe`, scratch HOME) as `keeperd --service`.
- **Method:** `ps -o rss=` and `top -l 1 -pid <pid> -stats pid,mem,idlew,cpu` at the start and 600 s
  later (`keeper-cli app health` answered `serving` before).

| Figure | At start | After 10 min idle |
| --- | --- | --- |
| RSS (`ps`) | 17 536 KiB | 4 480 KiB |
| Memory (`top` `mem`) | 8 545 KiB | 5 505 KiB |
| Idle wakeups (`top` `idlew`, cumulative) | 0 | 1 |
| CPU | 0.0 % | 0.0 % |

Well inside the spine's 60 MB; macOS compresses the pages an idle process does not touch, so its RSS falls
over the run. `top`'s `idlew` counts the times the process woke the CPU from idle: one in ten minutes, so on
macOS keeperd adds no idle wakeup to speak of (the switch's slow fallback read rides on timers the system
coalesces). It is not the same figure as Linux's context-switch count above.

Re-run on the reviewed tree (`a7c20e30`, origin/main merged as `57e79de5`), hesperia at load average about
45 falling to single digits, 2026-12-20 ~21:00–21:10 UTC, the same script and method:

| Figure | At start | After 10 min idle |
| --- | --- | --- |
| RSS (`ps`) | 18 128 KiB | 18 176 KiB |
| Memory (`top` `mem`) | 9 008 KiB | 6 288 KiB |
| Idle wakeups (`top` `idlew`, cumulative) | 0 | 0 |
| CPU | 0.0 % | 0.0 % |

The pages were not compressed this time (less memory pressure), so RSS stayed flat at about 18 MiB, and no
idle wakeup was counted in ten minutes.

## What CI does NOT measure

CI never measures the **full** cold-start-to-interactive figure or idle memory —
both need the webview and, for cold start, a live per-account SDK activation
(Keychain + network). Those stay on the release checklist. CI also carries no
telemetry, analytics, or crash-reporting; the gates are pure offline tests.

## The companion against a real T3 Code server (companion E01 S9)

`scripts/companion-e2e.sh` measures as it proves: the real T3 Code 0.1.17 server with a stand-in agent,
and the real `keeperd` asked through the dispatch keeper's window uses. T3's own times are the start where a
change is T3's (`createdAt` of a question, `latestRunCompletedAt` of a turn). A run fails when a figure passes its
bound; the last one's are in `src-tauri/target/companion-e2e/report.json`.

Three runs, 2026-12-22, Linux 7.3 on a 16-thread laptop, **debug** builds with trace logs, load average 22 to 32
from other builds:

| From | To | Bound | Three runs, ms |
| --- | --- | --- | --- |
| *Connect* pressed (T3's command line runs once) | the first live list | 10 s | 671 · 1 066 · 2 136 |
| a conversation begun in T3 | shown working | 2 s | 153 · 181 · 444 |
| its question in T3 | shown needing an answer | 2 s | 61 · 65 · 179 |
| its turn over in T3 | shown idle | 2 s | 31 · 78 · 378 |
| pin, settle, snooze, archive or one undone, asked in keeper | done in T3 and shown (slowest of eight) | 2 s | 306 · 382 · 510 |
| a turn's end | its file in the session | 60 s | 5 104 · 5 143 · 5 359 |
| T3 answering again after a stop | the list whole and live | 60 s | 817 · 979 · 1 410 |
| T3 answering again after a crash | the list whole and live | 60 s | 353 · 1 215 · 4 221 |
| `keeperd` started again | the files of what ended meanwhile | 60 s | 437 · 601 · 1 012 |
| a row chosen, no window open | its conversation shown, signed in | 60 s | 3 765 (one run) |
| switched off | keeper's last connection to T3 closed | 1 s | 36 · 107 · 157 |

The window's figure is the first start of a WebKitGTK web view with no GPU, T3's own page and sign-in in it. The
five seconds before a file are keeper's own pause (a conversation is written at most once in 5 s). After
T3 was away keeper tries again after 1, 2, 4 … 30 s, or at once when the person looks at the companion's status, so
the two figures after a restart grow with how long T3 was away.

## The local socket, measured (123.1)

Story 123.1 measures keeper's local socket before 123.3 builds it: gRPC
(`tonic` 0.14) over a Unix socket against newline-delimited JSON over the
same socket and against the same call in-process, real MCP clients through
a stdio program on `rmcp`, and what another program of the same person can
already read of keeper. The spike's code lives on the throwaway branch
`spike/123-1`, never on `main`, and is kept as a git bundle with the story.

- **Base:** keeper `main` at `df74c488` (2026-11-24).
- **Hosts:** delectra (Linux amd64) and hesperia (macOS). The Linux dev
  container is used for no figure.

### Thresholds (committed before any figure)

For one connection, warm, and a 4 KiB call whose input is checked against
its JSON Schema before it is answered:

| # | Threshold | Hosts |
| --- | --- | --- |
| T1 | The wire adds at most **0.5 ms at p50** and **2 ms at p99** to the in-process call (gRPC over the socket minus the direct function call). | delectra, hesperia |
| T2 | gRPC's added p50 is at most **1.5 ×** NDJSON's added p50 over the same socket. | delectra, hesperia |
| T3 | The wire and `rmcp` add at most **12 MiB** to `keeper-cli`'s stripped release binary. | delectra, hesperia |
| T4 | The wire and `rmcp` add at most **8 MiB** to the app's stripped release binary. | hesperia |

A threshold is met only by a figure taken after the commit that wrote this
table. Each figure below names its run date beside this commit's.

### Figures

**hesperia** (macOS 27.0, arm64, `rustc` 1.99.1, `tonic` 0.14.9, `prost`
0.14.4, `rmcp` 3.10.0; spike `6e1b4f76` from base `df74c488`; run
2026-11-24 17:51–17:58 UTC, after the thresholds commit `c4dda2bf` of
17:18 UTC). The owner's own account, while he worked: load average 6 to 15
during the run, so the tails are pessimistic.

W1: the schema-checked echo, 10 000 warm calls, p50 / p99 in µs, one connection:

| Payload | gRPC, socket | NDJSON, socket | `tonic` over `duplex` | direct call |
| --- | --- | --- | --- | --- |
| 64 B | 32.9 / 64.1 | 8.0 / 16.1 | 14.8 / 28.6 | 0.1 / 0.2 |
| 4 KiB | 42.4 / 86.0 | 14.2 / 33.8 | 27.7 / 37.2 | 0.2 / 0.2 |
| 64 KiB | 302.0 / 537.0 | 196.8 / 340.9 | 135.8 / 258.6 | 0.9 / 1.2 |
| 1 MiB | 3 903 / 6 329 | 2 942 / 4 177 | 1 498 / 1 945 | 19.7 / 54.1 |

At 8 and 64 concurrent calls, gRPC shares one connection and NDJSON opens
one connection per caller. 4 KiB at 64 concurrent calls: gRPC 1 575 / 3 488,
NDJSON 233 / 974. One run of gRPC at 64 B and 64 concurrent calls broke with
`BrokenPipe` ("stream closed because of a broken pipe") and was recorded as
a failure, not a figure. 123.3 should look at this before it relies on one
shared connection. The full table is the run's `w1.json`.

W4: `keeper-cli`, stripped release binary: 10 055 296 B without the wire;
14 575 408 B with `tonic`/`prost`/`tower` and the input schema check
(`jsonschema`); 16 957 760 B with `rmcp` as well (+6.58 MiB). The app's
binary was not built on hesperia; it is owed.

W8: the three fixed tools' `tools` array is 590 B and 124 tokens
(`tiktoken-rs` 0.9.1, `o200k_base`). Each pinned candidate adds 222–243 B
(46–52 tokens). Two runs give identical bytes and SHA-256.

**delectra** (Linux 6.17.0-41-generic, x86_64, `rustc` 1.99.0, `tonic`
0.14.9, `prost` 0.14.4, `rmcp` 3.10.0; spike `6e1b4f76` from base
`df74c488`; run 2026-11-24 19:34–19:43 UTC, after the thresholds commit
`c4dda2bf` of 17:18 UTC). Command, on the spike branch:
`CLEAN=1 bash src-tauri/crates/spike-wire/scripts/run-linux-legs.sh <out>`.
Load average 0.29 at the start of W1.

W1: the schema-checked echo, 10 000 warm calls, p50 / p99 in µs, one connection:

| Payload | gRPC, socket | NDJSON, socket | `tonic` over `duplex` | direct call |
| --- | --- | --- | --- | --- |
| 64 B | 172.9 / 336.9 | 37.0 / 80.1 | 107.5 / 190.0 | 0.1 / 0.1 |
| 4 KiB | 179.9 / 303.8 | 42.3 / 94.2 | 123.7 / 210.5 | 0.2 / 0.2 |
| 64 KiB | 277.8 / 539.2 | 144.8 / 257.6 | 244.9 / 432.4 | 1.1 / 2.4 |
| 1 MiB | 3 341 / 5 957 | 2 241 / 4 184 | 3 350 / 5 266 | 22.2 / 60.3 |

4 KiB at 64 concurrent calls: gRPC 2 453 / 4 491, NDJSON 265 / 736. 47 of
48 cells ran; the 48th, gRPC at 64 B and 64 concurrent calls, broke with the
same `BrokenPipe` as on hesperia and is recorded under `failures` in the
run's `w1.json`. The break is therefore seen on both hosts, not only under
hesperia's load.

W4: `keeper-cli`, stripped release binary: 11 769 488 B without the wire;
17 067 832 B with `tonic`/`prost`/`tower` and `jsonschema`; 19 720 952 B
with `rmcp` as well (+7.58 MiB). Build times: base 89 s after
`cargo clean`, then +gRPC 46 s and +`rmcp` 62 s incremental, and 6 s after
touching `spike-wire`. delectra builds through `sccache`, so the "clean"
build was sccache-warm, not cold. `cargo deny` is not installed there; the
crates added to `Cargo.lock` are listed in the run's `added-crates.txt`
without a licence check.

W7 (a), `rmcp`'s client only: in `Discover` mode the server answered
`2026-07-28`, in `Initialize` mode `2025-11-25`; both listed the three
tools and called `search_operations`, `describe_operation` and
`call_operation` through the socket, every line teed.

W8: identical to hesperia: the three fixed tools' `tools` array is 590 B and
124 tokens (`tiktoken-rs` 0.9.1, `o200k_base`); with one pinned candidate
833 B / 176 (`graph.query`), 819 B / 172 (`notes.search`), 812 B / 170
(`sessions.list`). Two runs give identical bytes and SHA-256.

W12, `bwrap` 0.11.0 against the spike's socket at
`~/.spike-123-1/wire/wire.sock`: with `--ro-bind / / --unshare-all` and the
home visible, **connected**; with `--tmpfs $HOME` as well, **refused**
(transport error). Not a gate (CR-9).

| # | hesperia | delectra |
| --- | --- | --- |
| T1 | **met**: +42.2 µs p50, +85.7 µs p99 | **met**: +179.8 µs p50, +303.6 µs p99 |
| T2 | **not met**: gRPC's added p50 is 3.01 × NDJSON's (42.2 / 14.0 µs) | **not met**: 4.27 × (179.8 / 42.1 µs) |
| T3 | **met**: +6.58 MiB | **met**: +7.58 MiB |
| T4 | not measured (app build owed) | — |

**Owed** (no figure is given for any of them):

- W4: the app build and T4 (hesperia); `cargo deny check licenses bans
  sources` over the added crates (both hosts).
- W7 (a) in Claude Code, W7 (b) in Claude Code, Cursor and VS Code, and
  Claude Code's `/context` figure for W8 (hesperia, after the owner signs
  Claude Code in).
- W11's Linux leg (delectra, behind the program's keeper-hq instance) and
  W11 (a)–(d) on the Mac.
- W12's Mac leg.
- The second-user legs: W9's two refusals on delectra and a second
  logged-in session on hesperia.
- W2, W3, W5, W6, W9's uid/gid/pid and W10 were run on neither host.
