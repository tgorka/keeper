# Local API

keeper serves a local API over one Unix domain socket at `<data dir>/wire/wire.sock` (story 123.3):

- the macOS app: `~/Library/Application Support/dev.tgorka.keeper/wire/wire.sock`;
- the Linux app: `~/.local/share/dev.tgorka.keeper/wire/wire.sock`, or `$XDG_DATA_HOME/dev.tgorka.keeper/wire/wire.sock`
  when `XDG_DATA_HOME` is an absolute path (a relative or empty one is ignored);
- `keeper-cli serve --state <dir>`: `<dir>/wire/wire.sock`.

`$XDG_RUNTIME_DIR`, `/tmp` and TCP are never used. There is one listener per data directory.

The `wire/` directory is mode `0700` and the socket mode `0600`. On every connection keeper reads the peer's uid from the kernel's credentials; a process of another user is closed with no byte read or written.

## Off by default

The setting `wire.enabled` is `0`. It is session state on this device only: no config file, no synced settings file and no other device can switch it on.

The app's socket is switched on in Settings › Agents › Local socket, on macOS and Linux; `keeper-cli serve` is switched on at a terminal; a debug build also serves with `KEEPER_WIRE_DEBUG_ON=1` (a release build ignores the variable). Agents draw panels only while the same section's second switch, "Let agents on this computer draw panels and show things in keeper" (`wire.surfaces`), is on too.

## What it serves

Only the `app` reads, `companion.status`, `messages.draft` and `describe`:

- `app.version`
- `app.modules`
- `app.health` (no sentence over the socket)
- `app.safe_to_close` ([Can keeper close now?](#can-keeper-close-now))
- `app.capabilities`
- `app.domains` (empty for a caller on the socket)
- `app.home` (see [This device's home](#this-devices-home-apphome))
- `companion.status`, from keeper's background service and the desktop app only (see [The companion, `companion.status`](#the-companion-companionstatus))
- `messages.draft`, from the same two, and not through the browser's door (see [A draft of a message](#a-draft-of-a-message-messagesdraft))

Every other operation answers `NOT_FOUND`.

## The envelope, `keeper.wire.v1`

One JSON object per line, ended by `\n`. Each side's first line is `hello`:

```json
{"type":"hello","wire":["keeper.wire.v1"],"client":"me/1"}
{"type":"hello","wire":"keeper.wire.v1","app_version":"0.12.0","catalogue_digest":"…","max_line_bytes":4194304,"max_in_flight":64}
```

A client that T3 started in a conversation may say so with `"t3_thread":"<its id>"` in its `hello` (at most 512 ASCII letters, digits and `-._~:%`, a letter or a digit first). keeper shows it at a panel drawn over that connection as what T3 told, and nothing else reads it: it proves nothing, no answer depends on it, and one of another shape is passed over. `keeper-cli mcp` reads it from `T3CODE_THREAD_ID`, the one variable of T3's that passes when the program clears its environment, and only where it has that shape.

Then the client sends `call`, `watch`, `describe` or `cancel`, each naming its call by a `call_id` (a ULID, upper case), many at once on one connection:

```json
{"type":"call","call_id":"01JD3N1X8Q2W9V4C7B6M5K0H3R","operation":"app.version","input":{}}
```

The server answers:

- `reply`: the one answer of a `call` or a `describe`, with `output` or `error`;
- `event`: one item of a `watch`, with `seq` 1, 2, 3 …;
- `end`: a stream's last frame, with `error` unless it simply finished;
- `close`: the server's last line when it closes the connection for a reason of its own.

An error carries a code (`NOT_FOUND`, `INVALID_ARGUMENT`, `REFUSED`, `UNAVAILABLE`, `CONFLICT`, `DEADLINE_EXCEEDED`, `CANCELLED`, `RESOURCE_EXHAUSTED`, `INTERNAL`) and keeper's fixed sentence for it; a module's own text is logged, never sent. The one exception is keeper's window's own pair to `keeperd` (the person, `Caller::Local`, never a door): there a module's error keeps its kind and its sentence (`not_held`, `unknown_domain`), as the embedded app answers them.

**`open_window`** (`{"type":"open_window","call_id":…,"link":<optional keeper:// link>}`) asks for keeper's window, at the link when there is one. It is no operation: it is in no catalogue and `describe` does not list it. `keeperd` answers it whatever the switch says and starts a window when there is none (below). Where the app hosts keeper itself, its socket answers it with its own window, so only while the wire is on: it shows and focuses the window, hidden or not, and answers `{"window":"focused"}` and nothing more, or `UNAVAILABLE` (`window_closed`) when it has none. It follows only a link that navigates (`keeper://d/…`, `keeper://view/…`); any other is left out and the window alone is shown. `keeper-cli serve` has no window, and the frame is an unknown type there (`INVALID_ARGUMENT`, field `/type`).

How often a window comes forward is bounded for the whole listener, whoever asks (*Limits*); past that the answer is `RESOURCE_EXHAUSTED` (`window_opens`, retryable) and nothing opens. Two things are not held up by a program that asks without end. A launch of keeper: one place more is kept for a process that has not opened the window in the last minute, as the kernel names it at the socket, and the launcher asks again for up to two seconds. And a start of the window: with none attached the frame is not counted, since `keeperd` starts one window at a time and lets failed starts cool down. A frame that arrives on a connection of the catalogue after the switch moved opens nothing (`switched_off`, `switched_on`), even when that connection's end is not written yet. The setting itself is asked as the frame comes, so one that was off and on again since the connection began opens nothing for it either.

### A stream's opening

A stream whose first events are an opening set ends that set with one ordinary `event` whose `output` is the reserved object `{"opening_complete":{"count":n}}`, `n` being how many events came before it (KD/AD-9). `a2ui.state_watch` sends one full batch per surface the caller may see, then the boundary (first, with `count` 0, when there is none), then each change:

```json
{"type":"event","call_id":"01JD3N1X8Q2W9V4C7B6M5K0H3R","seq":1,"output":{"surfaceId":"orders","revision":2,"messages":[…]}}
{"type":"event","call_id":"01JD3N1X8Q2W9V4C7B6M5K0H3R","seq":2,"output":{"opening_complete":{"count":1}}}
```

The key is reserved: no operation answers an object whose one key is `opening_complete`, and keeper refuses to start a stream whose event schema names it (`reserved_output`). It belongs to the stream, not to the operation, so no output schema in `catalogue/modules/*.json` names it; every channel relays it unchanged (the socket, `keeper-cli … --follow`, the window's `core_watch`).

**A client that validates events strictly** against the operation's output schema (`describe`, or `catalogue/modules/*.json`) must accept this one object out of band: read `output` as the boundary when its one key is `opening_complete` (holding `{"count": n}`, `n` a non-negative integer), and validate every other event against the schema. For `a2ui.state_watch` that is: an `A2uiBatchVm`, or the boundary once, after the opening.

### keeper's window: the `core_*` commands

keeper's own window reaches the same catalogue as the person (`Caller::Local`), in process, through four generic commands (KD/AD-2); no view has a command of its own for an operation:

Only keeper's app window (`main`) reaches them: from any other window (print, voice, quick capture) `core_call`, `core_watch` and `core_describe` answer `REFUSED` `core_window_refused` before anything is dispatched, since the person's authority (`write`, `decide`, `secret`) must not reach a page made for one task. A window's watches end when it is destroyed.

The window reaches the domains' operations with the socket off: the process that holds the data directory (or, on a file system without locks, the one keeper running there) binds the catalogue to this device's domains, and binds it again whenever the paired server, its domains or their replicas change (a replica replaced under the same name is a new binding); `wire.enabled` only starts and stops the socket, which serves that same runtime, keeping its idempotency table and limits across a binding. Until the first binding after the agents server's start, `core_describe` and every call that reads a binding wait for it (up to 30 s): all but `a2ui.*` (which waits for its store instead), `app.version` and `app.health`. A call reads one binding's runtime and host together, while a stream's reach is checked against the binding live at each recheck.

- `core_call(operation, input)`: one call. An id the running catalogue does not list answers `NOT_FOUND` `unknown_operation` with the sentence above, before anything is dispatched; a stream answers `INVALID_ARGUMENT`. Any other refusal keeps the module's code, reason and detail (`CoreError`: `code`, `reason`, `message`, `retryable`), since the window is the person and not a door.
- `core_watch(operation, input, channel, document)`: follow one stream. Its frames are this envelope's: `{"type":"event","seq":n,"output":…}`, then `{"type":"end"}`, with `error` when the stream ended with one. Answers the watch's id. `document` is an id the page mints once (an empty one is `INVALID_ARGUMENT`): a watch from a new document of a window (it reloaded) ends that window's watches from the old one, and a watch of the old one that starts later answers `CANCELLED` `superseded_document`.
- `core_cancel(watch)`: end one watch of this window; an unknown id, or another window's watch, does nothing.
- `core_describe()`: the running keeper's version, the folded catalogue digest (SHA-256 over sorted `<module>:<sha256>\n` lines of `catalogue/modules/*.json`), per-module digests (`moduleDigests`), and every operation it lists, with its kind, effect, summary and input and output schemas.

The webview's client is `CoreClient` (`src/lib/core/`), typed from `catalogue/modules/*.json` by `bun run gen:core-types` into `src/lib/core/gen/modules/<module>.ts` and the barrel `src/lib/core/gen/operations.ts`; `bun run check:core-types` fails when any generated file differs from the snapshots. Each call runs in a `core.call` span and logs one `core.call` line at debug level (target `core`: `channel`, `hosted`, `operation`, `elapsed_us`, `outcome`), never a payload.

### Limits

| Limit | Value |
| --- | --- |
| A line, its `\n` included | 4 MiB |
| Calls and streams in flight per connection | 64; 256 on the pair of keeper's own window, one connection for all its views |
| Connections per listener | 128, of which agents' MCP servers (`keeper-cli mcp`) may hold 112; the rest stays free for a health check, a runner or a person's command |
| Calls in flight per listener | 256 |
| Events waiting to be written, per stream | 256, or 4 MiB |
| A frame not wholly written after | 10 s: the connection is closed |
| Deadline of a query / a command (also the default) | 30 s / 120 s |
| `open_window` bringing keeper's window forward, per listener | 3 at once, then one a second |

## Two things a client meets

- **Keep the connection open until the answers arrive.** `printf '…' | nc -U <path>` gets no answer: the end of the client's write side ends the connection. Use `socat`, or a client that does not half-close.
- **Read promptly.** The 10 s limit is a frame's age, so a client that reads one slow stream behind other answers is closed by it before the per-stream bound fires. Read promptly, or open a second connection for a slow stream.

## A second keeper on the same data directory

keeper holds `<data dir>/keeper.lock` for its whole run, wire on or off. On macOS a second keeper process on the same data directory (a development build beside the installed app, say) asks again for ten seconds, then opens nothing there, names the holder and offers to try again. On macOS and Linux alike, where the lock cannot be asked for at all (a file system without locks), keeper opens its data, logs one warning, and the socket stays off; agent panels stay closed too.

On Linux a second launch normally never gets that far: keeper is one per session, and launching it again brings the running window forward. A second keeper that does start (no usable session bus, so nothing ends it) takes the lock as it finishes starting, asking again for ten seconds; still refused, it runs on with the socket off and agent panels closed, logs one warning naming the holder, and Settings › Agents › Local socket names the holder and changes nothing there: the switches are the holder's. Quit the other keeper and start this one again.

## keeper's background service, `keeperd`

`keeperd [--data-dir <dir>] [--service]` (story E02 S2) is keeper's core with no window, on macOS and Linux. Its data directory
is the app's unless `--data-dir` names another. It takes `<data dir>/keeper.lock` before it opens any store; held by
another process (the app, say), it exits `3` naming the holder and opens nothing. It runs only while the device's
`daemon.mode` is `daemon` (default `embedded`: it exits `3`, "daemon mode is off for this data directory"), unless the
person's service manager started it (`--service`, below). `keeperd` reads it from `wire/state.db`, or, before that store
exists, from `keeper.db` read-only, and exits `3` while it is `embedded`, creating nothing: no `wire/` and no
`state.db`, so the one-time copy waits for the first host of the core to hold the lock in daemon mode, or the first
`keeperd --service` start. Both hosts read the switches from `wire/state.db` after that copy (story E02 S3), so a
switch changed in keeper's window reaches a `keeperd --service` started later.

- **Its own state**: `<data dir>/wire/state.db` (mode `0600`) holds the socket's switches, `daemon.mode` and the A2UI
  sync keys (`docs/settings-keys.md`), and a mirror of keeper's window's `agents.server_url`. The first host of the
  core to hold `keeper.lock` (keeperd, or the app embedding it) copies them once from `keeper.db`, read-only, and never
  reads `keeper.db` for them again: both modes read the same switches (story E02 S3). It also owns
  `<data dir>/a2ui/a2ui.db`, the one store of agent panels: an agent draws with no window open, and the window reads
  the panels when it attaches. Before its schema steps forward, keeper leaves a verified copy beside it
  (`a2ui/a2ui.db.v<N>`, without unsent typed text, kept for 14 days or until a kept state is removed) so rolling back to
  an older keeper is putting that file in place of `a2ui.db` without `-wal` and `-shm` while no keeper runs. Where that
  store does not open, as one of a newer keeper after a way back, everything
  else runs, `a2ui.*` answers `UNAVAILABLE` (to the window with the reason `a2ui_store_failed`) and the window says it once (D-125). With no replica to sync through, the panels stay on this device in daemon mode, and
  Settings says they sync again when keeper's background service opens your domains. The proposal record stays `<data dir>/wire/proposals.jsonl`, beside it. The settings and the
  proposal list are operations of module `wire` (`wire.settings`, `wire.settings_set`, `wire.proposals`,
  `wire.proposal_decide`) that only keeper's own window may call: every door answers `NOT_FOUND`, the bytes of an
  unknown operation, and `describe` lists none of them.
- **The socket**: in daemon mode `keeperd` binds `wire.sock` whatever `wire.enabled` says. While the wire is off it is
  the launcher alone: `hello` carries `"state": "launcher"` and an empty `catalogue_digest`, every `call`, `watch` and
  `describe` is `REFUSED` (`wire_off`, "keeper's wire is off: switch it on in keeper's Settings"; `keeper-cli` exits
  `3`), and the one frame it accepts is `{"type":"open_window","call_id":…,"link":<optional keeper:// link>}`. While
  the wire is on it serves the catalogue under the app's rules (`Listener::Daemon`: the MCP door at most `propose`,
  agent panels under `wire.surfaces`) and still accepts `open_window`. A switch either way closes the connections of
  the other mode (`UNAVAILABLE`, `switched_off` / `switched_on`); the next connection meets the new state within one
  poll, and the socket stays bound.
- **Locked and recovery starts** (D-118, story 2.3): when local encryption at rest stands on the data directory and
  `keeperd` has no key yet, it inspects protection before opening any database, replica, or network connection. It
  still takes `keeper.lock` and binds `wire.sock` as a small closed service with no catalogue: `hello` carries
  `"state": "locked"` (healthy protection awaiting unlock) or `"state": "recovery"` (damaged, unreadable, rolled-back,
  or incomplete protection files, or any surviving encrypted store without an envelope; never falls back to plain; a store other than `keeper.db` and `wire/state.db` that is no SQLite is damaged, not encrypted, where one of these two stands plain and the other is plain or not there, and does not count) and
  an empty `catalogue_digest`. Every `call`, `watch` and `describe` is answered `UNAVAILABLE` with reason `"locked"`
  (`retryable: true`, "keeper is locked: open keeper to unlock this device") or `"recovery"` (`retryable: false`,
  "keeper's data on this device needs recovery before it can open"), and `open_window` answers cleanly on the same
  socket without falling back to embedding. `keeper-cli` exits `5` for `locked` and `6` for `recovery` across its
  command families (including `mcp`, `context-review`, `serve`, `accounts domains`, `files`, `connections`,
  `transcripts`, `workflows`, `rooms bridge`, and `debug app-start`; `--json` carries `"reason": "locked"` or
  `"reason": "recovery"`, while unrelated wire errors omit `"reason"` to preserve `INV-2`). When `keeperd` is
  listening, its status is authoritative (`keeperd` links `keeper-vault` and validates envelope/latch syntax, format
  versions, header match, and `envelope.seq >= latch.seq`). When no listener answers, `keeper-cli` stays `vault-free`
  and inspects protection by vault/latch filenames alone on the app's data directory (never opening any app database)
  and by filenames plus known encrypted-store headers on explicit standalone `--state` directories outside the app's
  directory — so a syntactically corrupt or rolled-back envelope whose filename still stands reports `locked` offline
  and `recovery` once `keeperd` is listening. When the data directory itself is missing while a sibling `.latch`
  survives, neither `keeperd` (nor `keeperd --keep-key`) nor `keeper-cli` creates the directory.
- **No window**: `keeperd` runs modules `app`, `wire` and `a2ui` itself; every other module runs in keeper's window and is listed in
  `describe` with `"hosted": "shell"`. With no window attached, such an operation answers `UNAVAILABLE` "keeper's
  window is not open" (`window_closed`; `keeper-cli` exits `1`) after every rule of the dispatcher and before the
  domain is looked up. With a window attached, `keeperd` runs every rule first and the window only executes, as the
  caller (`cli`, `mcp` or `web`) the call came with. `open_window` answers only `{"window":"focused"}` or
  `{"window":"started"}`, never what the window said. With no window, keeperd starts one: the `keeper` beside its
  own executable (on macOS the bundle's `Contents/MacOS/keeper`, exec'd directly, never through LaunchServices;
  never a path a caller names), with one end of a socket pair (below); a second `open_window` while it starts starts
  nothing. Where it cannot (no `keeper` there) it answers `UNAVAILABLE` (`window_unstarted`). After a start that
  failed to spawn or attach, starts cool down (1 s, doubling to 60 s, reset by an attach); inside the cooldown it
  answers `UNAVAILABLE` (`window_cooling_down`, retryable), and the launcher shows that sentence in a dialog.
- **keeper's window**: the window keeperd started is keeperd's client. It holds `<data dir>/shell.lock`, never
  `keeper.lock`, and opens only the stores that are the window's (`keeper.db`, `archive.db`, the agents server's
  replicas). Its own requests — the webview's `core_*` commands and Settings › Agents › Local socket — travel over
  the pair as the person, and keeperd relays the calls of the modules the window runs back over the same pair. A
  window whose catalogue differs from keeperd's does not attach and offers to restart keeper's background service; a
  window whose pair closes exits.
- **The launcher**: `keeper` started from a launcher, the Dock or a link, in daemon mode, sends `open_window` and
  exits `0`. Nothing answering and `keeper.lock` free, it asks the service manager to start keeperd
  (`systemctl --user start keeperd.service`, `launchctl kickstart gui/<uid>/dev.tgorka.keeperd`; a failure is only
  logged) and waits five seconds; still nothing, it embeds keeper's core itself and Settings says "keeper is running
  without its background service". `keeper.lock` held by keeperd and nothing answering (stopped, say), it never
  embeds: it says "keeper's background service is not answering." and offers Restart, the service manager's restart,
  never a kill.
- **Ready and stores**: `RUST_LOG=info keeperd` logs `daemon.ready` (`listener`, `state`, `doors`, `socket`) and
  `daemon.stores` (the stores it owns: `wire/state.db`, `wire/proposals.jsonl`, `a2ui/a2ui.db` and its copies) on stderr.
- **As a service** (story E03 S1, `docs/linux.md` § keeper's background service): `--service` is how the person's
  service manager starts it. The enabled unit (or the loaded LaunchAgent) is daemon mode, so `daemon.mode` is neither
  read nor written: it serves whatever `daemon.mode` says. The lock still comes first, so a running embedded keeper
  makes it exit `3`.
- **Readiness**: under systemd (`$NOTIFY_SOCKET` set, a path or an `@abstract` name; Linux only) `keeperd` sends one
  datagram `READY=1` with `STATUS=launcher`, `STATUS=catalogue`, `STATUS=locked`, or `STATUS=recovery` once it holds
  the lock and `wire.sock` is bound, and `STOPPING=1` when a signal stops it. A held lock exits `3` before any
  `READY=1`. A send that fails is logged and `keeperd` keeps serving. It reads `$NOTIFY_SOCKET` once at start, before
  any thread exists, and removes it from its environment, so nothing it starts inherits it; it sends non-blocking from
  an unbound socket and listens on nothing new (an empty `@` name is refused).
- **At login on macOS** (story E03 S2): the bundle carries `Contents/MacOS/keeperd` and the agent template
  `Contents/Library/LaunchAgents/dev.tgorka.keeperd.plist` (`deploy/macos/dev.tgorka.keeperd.plist`). Settings ›
  Background & dock › Background service renders it for the `keeperd` beside the running `keeper`, writes it to
  `~/Library/LaunchAgents/dev.tgorka.keeperd.plist` (`0644`, whole or not at all, never through a symbolic link or
  over a linked file) and runs `launchctl bootstrap gui/<uid>` on it; off removes the file first, then runs
  `launchctl bootout gui/<uid>/dev.tgorka.keeperd` (keeperd gets SIGTERM) and waits up to 50 s for launchd to let the
  job go. The file goes first because a switch made from keeper's window attached to keeperd may not outlive the
  bootout (the window is keeperd's child and exits with it); with the file gone keeperd does not start at the next
  login either way. A `keeperd` under App Translocation (a downloaded build opened where it lies) is refused: move
  keeper to a folder such as /Applications first. The agent runs `keeperd --service` in the
  person's Aqua session (`RunAtLoad`, `LimitLoadToSessionType=Aqua`, `ExitTimeOut=45`), and launchd starts it again
  only after a crash (`KeepAlive` = `Crashed`): exit `1`, `2` or `3` stays down, so switching it on while keeper's
  window embeds the core (which holds `keeper.lock`) makes it exit `3` once, and it starts at the next login or at
  the launcher's `launchctl kickstart`. Its stdout and stderr go to `~/Library/Logs/keeper/keeperd.log`, beside the
  app's `keeper.log`. When the person has turned keeper off under System Settings › General › Login Items › Allow in
  the Background, `launchctl print-disabled` lists the label as disabled, the switch reads on, and the sentence under
  it says where to allow it; the switch then writes the file and bootstraps nothing. A plain agent, not
  `SMAppService`: keeper is signed ad-hoc (no Apple Developer Program membership), and an `SMAppService` registration
  pins one build's signature, so every rebuild would stop the login start (`docs/constraints-and-limitations.md`).
  Switching it off while keeper's window is attached to keeperd ends the pair, and the window goes with it; the next
  launch embeds.
- **Stop**: on SIGTERM or SIGINT it stops accepting, ends every open stream with `end` (`UNAVAILABLE`, `stopping`),
  refuses every new frame `stopping`, lets each call in flight finish within its deadline (a command past it is
  answered `DEADLINE_EXCEEDED` and runs on), then closes each connection and the window's pair, waits up to 15 s for
  the windows it started to exit (story E03 S1: under the service manager they share its unit, and what outlives
  keeperd there is killed), unlinks the socket, releases the lock and exits `0`.

### The shell channel

keeperd starts keeper's window with `KEEPER_SHELL_FD=<n>` naming one end of a `UnixStream::pair()`, passed at its own
number and inheritable only in the child; keeperd keeps its own end, and every copy in its own process, close-on-exec.
The window adopts it first thing in `main`: it proves the number open, a Unix stream socket, sets close-on-exec again,
forgets the variable, and on Linux sets `PR_SET_DUMPABLE 0`; a value that is anything else stops it (exit `2`). The
pair carries `keeper.wire.v1` both ways, told apart by `type`:

1. The window says `hello`; keeperd answers with its `hello` (its catalogue digest). A different digest: the window
   says nothing more and closes the pair.
2. The window sends `{"type":"attach","wire":"keeper.wire.v1","modules":[…],"domains":[{"server","domain","actor",
   "eligible":null|"<reason>"}],"vaults":[…],"server_url":<string|null>}`: the modules it runs, the domains it holds,
   its vaults and its `agents.server_url`.
3. From then on its `call`, `watch`, `describe` and `cancel` are served as the person (`Caller::Local`), with the
   envelope's limits and order and one audit line each (`channel="shell"`). keeperd's `call`, `watch`, `cancel` and
   `open_window` relay its hosted modules' calls, each naming its caller (`"caller":"wire","door":"cli"|"mcp"` or
   `"caller":"local"`); the window runs them as that caller and decides nothing, and answers with `reply`, `event`
   and `end`. A relay as `local` runs only as the echo of a request the window itself has in flight (Threat model,
   *Shell channel*); anything else is `NOT_FOUND`.
4. `{"type":"domains",…}` replaces the report; `{"type":"server_url","value":<string|null>}` updates keeperd's mirror
   of `agents.server_url` (`null` removes it).
5. On a close check keeperd sends `{"type":"close_facts","call_id":"…"}` on the attached pair. The
   window answers off its frame reader with recording and transcription flags and counts of unsaved
   files, drafts and uploads, and with no name. keeperd counts its own uploads in daemon mode.
   No window is launched or focused. A detach, a missing reply after one second or an unreadable reply
   leaves those facts unknown. keeperd keeps no previous answer.

## The browser door, `keeper-web-host` (story E04 S1)

keeper's browser extension reaches keeper through browser native messaging, never a port (KD/AD-6). The extension
calls `chrome.runtime.connectNative("dev.tgorka.keeper")`; Chromium or Google Chrome starts the host named in that
host's manifest, `keeper-web-host`, which ships beside `keeper-cli`: `bin/keeper-web-host` in the Linux tarball and
the Nix package, `keeper.app/Contents/MacOS/keeper-web-host` on a Mac. It is a client of the socket like `keeper-cli
mcp`: it binds nothing, holds no rule, store or credential, and keeper's dispatcher decides everything.

- **The caller.** The browser passes the calling extension's origin as the first argument. Anything but
  `chrome-extension://<pinned id>/` — another extension, no argument — exits `2` before the socket is dialled. The
  pinned id has one source, `web-extension/extension-id`; `web-extension/extension-key.txt` is the public key it is
  derived from (a test recomputes it).
- **Framing.** Each message either way is a 32-bit length in native byte order, then that many bytes of JSON. The host
  dials `<data dir>/wire/wire.sock` with the checks every client makes (the data directory, the listener's uid), says
  `hello`, and passes keeper's `hello` on as its first message. A `call`, `watch` or `describe` from the browser goes
  to keeper with `"door":"web"` set, whatever it said; `cancel` as it came. `hello`, `open_window` and any other type
  are answered by the host itself — a `reply` with `INVALID_ARGUMENT` on `/type`, the `call_id` as sent — and reach
  nothing. A body that is not one JSON object ends the conversation with `close` (`framing`), a length over the line
  limit (4 MiB) with `close` (`line_too_long`), both exit `1`. With no keeper to dial (keeper not running, or an app
  with its wire off) the host's one message is `close` `UNAVAILABLE` (`not_running`, "keeper is not running, or its
  wire is off"), exit `1`. The end of stdin, or keeper closing the connection, ends it with exit `0` once what keeper
  sent has been passed on. It logs through `tracing` on stderr, never on stdout.
- **Parts.** Chromium takes at most 1 MiB in one message from a host, and up to 64 MiB in one message to it (Chrome's
  native-messaging documentation). A line of keeper's longer than 1 MiB reaches the extension as
  `{"type":"part","id":<n>,"index":<i>,"count":<n>,"data":"<a slice of the line>"}` messages, `index` from 0, cut on
  character boundaries so that each message stays within 1 MiB; one writer owns stdout, so a line's parts are never
  interleaved with anything. Joined in order, the `data` are the line's JSON text (`src/lib/core/native-parts.ts`
  refuses a part out of order, missing or repeated).
- **The switch.** The Web door answers only while `wire.enabled` and Settings › Agents › Local socket › "Let keeper's
  browser extension use keeper" (`wire.web`, default off) are both on. With the wire off a `keeperd` answers
  `REFUSED` `wire_off`; with `wire.web` off every Web call, stream and `describe` is `REFUSED` (`web_off`, "keeper's
  browser door is off: switch it on in keeper's Settings"), the same bytes whatever was asked, and a Web stream ends
  `web_off` within a quarter second of the switch going off. `keeper-cli serve` has no browser door.
- **What it may do.** The Mcp door's column: reads within the reach list, writes at most `propose` (`refuse` stays
  `refuse`), `decide` and `secret` `NOT_FOUND` with the bytes of an unknown id, and no agent panel at all — agent
  panels live only in keeper's window, so every `a2ui.*` operation (a read, a stream, a `present` call) answers
  `REFUSED` `surfaces_refused` on the Web door whatever `wire.surfaces` says, and `describe` through it lists none.
- **Manifests.** A host manifest names the host's absolute path and admits only the pinned extension:

  ```json
  {"name":"dev.tgorka.keeper","description":"keeper's browser door","path":"/abs/keeper-web-host","type":"stdio","allowed_origins":["chrome-extension://lebdgneckmnncgjalmcdhkpcncbmjfhh/"]}
  ```

  On NixOS `programs.keeper.web.enable = true` writes `/etc/chromium/native-messaging-hosts/dev.tgorka.keeper.json`
  and `/etc/opt/chrome/native-messaging-hosts/dev.tgorka.keeper.json`; the home-manager module
  (`homeManagerModules.default`, the same `programs.keeper.web.enable`) writes the user-level files below. Outside a
  Nix install keeper writes the user-level files itself when `wire.web` goes on and removes them when it goes off:
  `~/.config/chromium/NativeMessagingHosts/` and `~/.config/google-chrome/NativeMessagingHosts/` on Linux (under
  `$XDG_CONFIG_HOME` when set), `~/Library/Application Support/Chromium/NativeMessagingHosts/` and
  `~/Library/Application Support/Google/Chrome/NativeMessagingHosts/` on a Mac, each pointing at the
  `keeper-web-host` beside the running keeper (files `0644`), and writes them again at each start while `wire.web` is
  on, so a moved or updated install points at its own host. A manifest path that is a symbolic link (home-manager's)
  is left as it is, both ways; a directory on the way that is a symbolic link is refused, and nothing is written or
  removed. A manifest is written whole: a new `0644` file beside it, created without following a link, then renamed
  over it, so the browser never reads an empty or partial one. When the host is missing the switch is set all the same
  and Settings says why no manifest was written. Firefox is not served.

### keeper's extension, "keeper web" (story E04 S2)

The page that speaks through the host is keeper's own Manifest V3 extension (`web-extension/`, `src/web/`). Its one
permission is `nativeMessaging`: no host permission, no content script, no remote code. Every script is bundled and
served from the extension (`script-src 'self'`, `object-src 'none'`, `connect-src 'none'`; inline styles only, for
the toast library). Its `CoreClient` runs over the native port (`src/lib/core/native-transport.ts`): call ids are
ULIDs, a `part`ed line is joined before it is read, and when the port ends (keeper stopped, the host's `close`) every
call in flight fails `UNAVAILABLE` (`disconnected`) and the page connects again after 250 ms, doubling to at most
10 s, re-sending each open stream under a new `call_id`. It lists the bundled registry's views that say `web: true`
and whose module `app.modules` reports `ready`, shows keeper's version, and never calls an `a2ui.*` operation: agent
panels open in keeper's window (`bun run check:web-extension` fails a build that names one).

- **Build and load.** `bun run build:web-extension` writes `dist-web-extension/`; load it unpacked
  (`--load-extension=dist-web-extension`). The manifest's `key` is `web-extension/extension-key.txt`, so the unpacked
  id is the pinned one.
- **Pack.** `op run --env-file=.env.1p -- bun run pack:web-extension` signs a CRX3,
  `dist-web-extension/keeper-web-<version>.crx`, with the RSA key `op run` puts in `KEEPER_WEB_EXTENSION_KEY` (from
  1Password; never on disk, never logged). A key whose public half derives another id than
  `web-extension/extension-id` is refused and nothing is written. `bun run check:secrets` (and the pre-commit hook)
  refuses a private key anywhere in the tree.
- **Install on nixarchy.** home-manager: `programs.keeper.web.enable = true` for the host manifests, and
  `programs.chromium.extensions = [{ id = "<extension-id>"; crxPath = "<…>/keeper-web-<version>.crx"; version =
  "<version>"; }]` for the extension.
- **Owed (owner).** The pinned id is still a development key's whose private half was discarded: until the signing
  key is created in 1Password and `extension-key.txt` and `extension-id` are swapped for its public half and id in
  one commit, `pack:web-extension` refuses by design (`web-extension/README.md`).

## This device's home, `app.home`

`app.home` (`keeper-cli app home`) answers which channel and which features keeper resolved for this device, from the
documents of the domains it holds, by the rules keeper's window follows. It takes no argument:

```json
{"organisation":true,"channel":"nightly","channel_from":"organisation",
 "features":[{"id":"notes","stage":"off","shown":false,"locked":true,"from":"organisation"}],
 "unused_documents":0}
```

- `organisation`: whether this device reads an organisation's domain. Without one the answer is keeper's built-in
  defaults.
- `channel` is `latest` or `nightly`; a feature's `stage` is `latest`, `nightly` or `off`, and `shown` says whether
  that stage shows it on this channel; `locked` says the organisation set it for everyone.
- `channel_from` and `from` name the kind of layer the value comes from: `default`, `organisation`, `group`, `you`
  or `device`.
- `unused_documents`: how many documents could not be used. A domain that could not be read at all counts as one.

It is resolved from every domain the device holds, listed or not, so its answer has no place for a domain: no name, no
drive, no card and no sentence about a fault, only flags, a number and words of keeper's own closed lists. It decides
what keeper shows and permits nothing. While the domains are being opened, and while the organisation's documents are
not here or do not read, it answers `UNAVAILABLE`, retryable: the defaults would show what they hide.

`keeper-cli serve` reads the organisation's domain only when told to, with `--home`:

```sh
keeper-cli serve --state <dir> --url <url> --actor <actor> --client <client> \
  --database <own> --database <organisation> --domain <own> --home <organisation>
```

- `--home` names one of the `--database`s, and never a `--domain` (else exit `2`). A person's or a group's domain
  exits `3`. One that does not open, or whose server does not answer, is said on stderr and `app.home` answers
  `UNAVAILABLE`; the listed domains are served without waiting for it.
- That domain is opened and its directory unit followed, no other unit. It is handed to nothing but `app.home`:
  `app.domains` does not list it, and every other operation answers it as a domain nobody holds.
- Its kind is read again at each call from the person's list of domains. Once that list no longer has it, or before it
  is known, `app.home` answers the built-in defaults.
- Without `--home` the answer is the built-in defaults. A state that had one keeps following that domain while it is a
  `--database`: to be rid of it drop both, then delete `<dir>/<organisation>.*`.

A document names a device by its id, its name or its class. For a `keeper-cli` state the id is the one kept in
`<dir>/settings-device-id`, made at the first question; the name is the host name (in a container, the container's);
the class is `desktop`, as for `keeperd`, because the classes are `desktop`, `tablet` and `mobile`, and a computer
without a screen is still a computer.

## The companion, `companion.status`

The companion is the person's own T3 Code server on this device, which keeper finds and speaks to over loopback only,
while the device switch `companion.enabled` is on (D-50). Of its operations only `companion.status`
(`keeper-cli companion status` against keeper's background service or the desktop app's socket) reaches a door. It
takes no argument:

```json
{"available":false,"enabled":false,"found":false,"version":null,"connected":false,
 "history":"not_chosen","reason":"unavailable","sentence":"The companion is not available in this build of keeper."}
```

- `available`: whether the companion answers conversations now. `enabled` is the device switch; `found`, `version` and
  `connected` say whether keeper found the person's server, which version it is, and whether keeper holds a credential
  it accepts. `history` is `not_chosen`, `starting` (for a while after keeper starts it has not opened the chosen drive
  yet; `reason` is then `null`, and what ended meanwhile is kept once it has), `keeping` or `stopped`.
- `reason` is one of a closed list, and `sentence` says it in words: `unavailable` (this build has no companion
  server to offer), `off`, `no_cli`, `not_running`, `not_yours`, `wrong_version`, `not_connected`,
  `revoked`, `no_consent`, `readers_changed`, `zone_not_kept`, `disk`; `null` when all is well. With no server
  composed the answer is `unavailable` whatever the switch says; with the switch off it is `off`, and keeper has read
  nothing of the server's.
- It never names a conversation, a title, a count or a project.

Every other `companion.*` operation is `secret` or `decide`, so through the command line, MCP and the browser door it
answers the bytes of an unknown one, and `describe` does not list it; a door that is off refuses first. `keeper-cli
serve` hosts no companion, and a phone has none.

The companion window (`companion_open`, keeper's own windows only) shows T3 Code's own web client in one window titled
"Companion", on the server's loopback origin. It is not a window of keeper's process but keeper's program started
again as `keeper --companion-window` (`crates/keeper-companion-host/src/companion_process/`), which `main` answers before anything of
keeper's or Tauri's exists: it opens no data directory, store, log or lock, its web view has no message handler, and
there is no Tauri in it, so its page has nothing of keeper's to call. keeper's window process starts it, keeps one at
most and starts it again only when asked to open it. They speak over its standard input and output, one JSON object a
line, in two closed lists (`messages.rs`): to it `go` (an address), `raise`, `theme` and `close`; from it `ready`,
`raised`, `at` (a path, never the query or the fragment), `external` (an http(s) address), `geometry` and `closed`. It
ends when its input does, and keeper ends it when it says anything else or more than keeper reads. No address is ever in
its arguments or its environment, and no `KEEPER_` variable reaches it. `companion_open` answers that the window is open
only once it said so itself, `ready` for a new one and `raised` for one that was there and does not say `closed` right
after it. One that was closed or ends instead, or does not come forward within 20 seconds, is waited for and ended, and the
place opens in a new window; if it is not known to be over eight seconds later, the answer is `window_failed` and no other
starts beside it.

- **Where it goes.** The page stays on the server's origin (`about:` and same-origin `blob:` too). A web address
  elsewhere opens in the system's browser: at once when the person clicked a link to it or the page opened a window for
  their click, one address a click and within ten seconds of it, and otherwise only after the person's yes in a dialog
  that names the host. A frame in the page opens nothing and asks nothing. What the person did is WebKit's word on the
  gesture (Linux) joined with the last real click in the page's own document, kept in a script world the page cannot
  reach (`clicks.js`). A window the page opens is never shown: it waits, four at most and two minutes at most, for the
  address T3 Code sends it to. Any other scheme goes nowhere, `keeper://` among them.
- **What it keeps.** Each connection has web data of its own: a directory of mode 0700 with a name made at random under
  `companion/window` (on macOS the name is its data store's identifier), and `companion/window.current` names the one in
  use. The first window since keeper connected, which the companion module says (`fresh`), and any after a disconnect
  gets a new one, so nothing an earlier connection left is met again. `companion.disconnect` ends the window, waits until
  its process and the browser engine's are known to be over, and removes it; what could not be removed is the error
  `window_data_left`, and it is tried again when keeper starts and when a window opens. The window's size and place are in
  `companion/window.json`. In the web data itself the file `last` names the conversation that stood in the window last, by its
  environment's id and its own: opened as it was by a keeper that runs again, the window begins there, with its first load.
  A page of `/linked/…` is not noted.
- **Saving a file.** It arrives in the window's own web data first; then the window asks where it goes, in the desktop's own
  dialog, and moves it there. One that did not arrive whole or could not be written is said, and nothing of it stays.
- **What it leaves nobody.** Neither it nor the browser engine's processes leave a core dump, and on Linux no other
  program of the person's can look into it.
- **Signing in.** When the page stands on T3 Code's `/pair`, keeper signs it in with a one-time code it loads only on
  that origin, as a document that loads (T3 Code reads the code only then), once per arrival: without asking the first
  time after connecting and after the window's 30 days, and otherwise only after the person's yes in keeper's own
  dialog; then it loads the place the person was at.
- **Its look** is keeper's: a document-start script stores a `keeper` theme, made from `src/index.css`'s tokens in
  light and dark (`src/companion-theme/`), among the person's own themes in that window's storage and picks it,
  following the system's appearance: once, and again when keeper's theme changed. In between the theme is the person's to choose there. It replaces only what it wrote: a `keeper` theme the person edited there stays, and
  so does a list it cannot read. The same script folds T3 Code's list of threads once, where that window's storage says
  nothing of it yet: the window's 1200 pixels then hold the chat and its docked details, which T3 Code draws unfolded
  and folds for each conversation by itself. keeper writes nothing into T3 Code's home and changes nothing of any other
  T3 Code client.

## A draft of a message, `messages.draft`

A program on this computer may leave the text of a message for a room. The person reads it, may change it, and sends
it, or does not (D-53; [messages.md](messages.md#drafts-from-other-programs)):

```sh
keeper-cli messages draft --room matrix:roomid/abc:example.org --text "The build is green." --from release-bot
```

```json
{"draft":"01JFQ7Z0M3V8T1K5R9X2W4C6D8","state":"waiting"}
```

- `room` is the room's address by its id, as a session's README lists it under `rooms`. No operation lists, finds or
  checks a room. `text` is plain text of at most 16 KiB. `session` is the `keeper://d/` link of the session it belongs to.
  `from` is the name the program gives itself, of at most 40 characters. The person sees it as the program's own word.
- **It sends nothing.** It is refused (`writes_refused`) while `wire.writes` is `refuse`, and waits for the person under
  `propose` and `apply` alike. It is a write, so it counts to the ten a minute.
- **The answer is the same** whether there is such a room, whether the person is in it, and whatever became of any draft
  before. keeper's module does not know rooms, so it has nothing to tell. `messages.drafts`, `messages.next` and
  `messages.settle` answer every door the bytes of an unknown id.
- **Refusals** are about the input or a limit: `draft_too_long`, `draft_secret` (keeper's redactor found what looks like a
  key), `drafts_waiting` (20 wait), `drafts_unavailable`, and `INVALID_ARGUMENT` naming `/room`, `/text`, `/session` or
  `/from`.
- Two equal drafts are two drafts. An answer with the first one's id would say that it still waits.
- Through the browser's door, on `keeper-cli serve` and on a phone there is no such operation.

## A group's domain through `serve`

`keeper-cli serve` reads a group's domain (D-52) only when told to, with `--group-domain`, repeated for more:

```sh
keeper-cli serve --state <dir> --url <url> --actor <actor> --client <client> \
  --database <own> --database <group> --domain <own> --group-domain <group>
```

- `--group-domain` names one of the `--database`s (else exit `3`), never `--home`'s (else exit `2`).
- It is only read: a write to it is refused under `--writes apply` too.
- Its notes and plain texts are fetched into `<state>/<group>.files`, so `graph.search` finds them by their text, as it
  does those of a `--domain` ([search.md](search.md#for-agents-keeper-cli-and-mcp)).
- Its membership and kind are asked at every call, and what the group does never keeps `--domain`'s domains from being
  served: one that may not be read now is said on stderr, and is served once it may.
- `--node-context` keeps to the one `--domain`, with or without a `--group-domain` beside it.

## Graph rows of an unlisted domain

A domain taken off the list keeps its graph rows until it is revoked: there is no unsubscribe yet.

## The test client

```sh
cargo run --manifest-path src-tauri/Cargo.toml -p keeper-wire-api --example wire_probe -- --data-dir <dir> app.version
```

## The command line, `keeper-cli`

keeper ships `keeper-cli` inside the app: `/Applications/keeper.app/Contents/MacOS/keeper-cli` on a Mac. To put it on
`PATH`, link it (`ln -s /Applications/keeper.app/Contents/MacOS/keeper-cli ~/.local/bin/keeper-cli`, or any directory
on your `PATH`); a link follows the app across updates. On Linux it is `bin/keeper-cli` beside `bin/keeper` in the
release tarball, and the Nix package (`programs.keeper.enable`) puts it on `PATH` with the app; the release's separate
`keeper-cli-<target>` asset is the same program, checked with `sha256sum -c keeper-cli-<target>.sha256` before
installing it.

Its verbs are keeper's list: `keeper-cli <module> <verb>`, the flags from the operation's input (`--input <json | @file
| ->` for anything nested), `--json`, `--deadline <seconds>`, and `--follow` for a stream. `keeper-cli describe [words…]`
lists them.

- With keeper running and the wire on, `keeper-cli` is its client over this socket, and offers what that keeper
  lists. It carries no token: the socket is the authority. A `decide` verb answers `NOT_FOUND`: a proposal is
  decided in Settings, or, with keeper quit, by a `keeper-cli` state of your own.
- Otherwise, with no `--state`, it waits two seconds and answers "keeper is not running, or its wire is off". It
  never opens keeper's own data.
- With `--state <dir>`, a state directory of `keeper-cli`'s own, it runs in-process on it with the token from
  `KEEPER_GRAPH_TOKEN`, issued for that state outside `keeper-cli` (never on the command line).

Exit codes: `0` success (a proposal made too), `1` operational, `2` configuration or usage, `3` a prerequisite is
missing (the wire off, the lock held, no listener and no state of its own), `4` it did not run, `5` keeper's data is
locked, `6` it needs recovery. `app safe-to-close` has [codes of its own](#can-keeper-close-now) besides.

### Can keeper close now?

`keeper-cli app safe-to-close` says whether keeper may be closed now and what stands in the way, by kind and count and
with no name of a file, a domain or a person; `--json` says it in one line. It asks a running keeper
`app.safe_to_close` once and only reads: it starts nothing, opens no window, keeps no lock and writes no file, with
`--state <dir>` too. While no window is attached keeperd asks the system whether somebody holds `shell.lock`; it does
that only while it starts no window itself, and lets go at once. The whole takes five seconds at most
(`--deadline <seconds>` changes that). MCP and the browser do not have this operation: it is about the whole device.

No list names it, neither `describe` nor `app.capabilities`: a `keeper-cli` from before this command makes its verbs from
the list and ends with `0` whatever they answer. Such a one ends with `2`, as for any verb that is not there. Whoever
asks over the socket by themselves reads `status`, and takes nothing but `safe` for a yes.

| Exit | `status` | What it means |
| --- | --- | --- |
| `0` | `safe` | Everything is known, and nothing is in the way. |
| `3` | `unknown` | It cannot be told: no keeper answered in time, its socket is off, it is too old for the question, a window did not answer, or a queue could not be read. Never taken for safe. |
| `5` | `locked` | keeper's data is locked. A locked keeper has nothing open: closing it cuts nothing. |
| `6` | `recovery` | The same, of data that needs recovery. |
| `10` | `blocked` | A recording runs, or its files are still being written. |
| `11` | `blocked` | A sound device is being read. |
| `12` | `blocked` | A window holds words that are not safe on this disk, or somebody dictates. |
| `13` | `blocked` | A transcription a person asked for runs or waits its turn, and none of the first three is there. |
| `14` | `blocked` | An upload from the Files pane runs, and none of the first three is there. |
| `15` | `blocked` | Changes wait to be sent, and none of the others is there. |

The code is that of the first kind in this order that is under way; the document has all of them, and says with `null`
what is not known beside it. What `10`, `11` and `12` stand for nobody can bring back; what `13` and `14` do can be begun
again. The changes of `15` are on this device's disk and are sent after the next start. Whoever passes over a lesser
kind is never left without the greater: where a transcription runs and a window did not answer the code is `3`, and so
it is where a change waits and one of the others is unknown.

```json
{"status":"blocked","blocks":{"recording":false,"device_fetch":false,"transcription":false,"unsaved_files":2,"unsaved_drafts":0,"uploads":0},"waits":[{"files":3,"folders":0,"graph":0,"jobs":0,"outbox":1,"live_drafts":0}]}
```

- A fact that is not known is `null`.
- `unsaved_files` and `unsaved_drafts` are what the windows hold at that moment and this disk has not. Each window is
  asked anew and counts itself; one that does not answer within 0.7 s makes both `null`. Asking writes nothing. Counted
  are:
  - words from the first letter until the disk has them: of files, passage comments, graph nodes, notes, details and
    transcripts of recordings, rules for agents (`unsaved_files`), and of agent sessions, chats, threads, message edits,
    changes to messages waiting for approval and whatever form keeps its text (`unsaved_drafts`). keeper writes them
    down when the person pauses, after a second and a half at the latest, so in ordinary use this is a short moment;
  - the same words for as long as the disk refuses them, also of a window that is closed by now, and a Keeperbook page
    that it refuses. While the disk has not answered yet for such a window, both are `null`;
  - what a page gives to the browser's store, for a second: WebKit has it on the disk half a second later and tells
    nobody;
  - a field that keeps nothing, as a setting or the name of a view, while somebody's words stand in it
    (`unsaved_drafts`);
  - files that are not sent with a message, and a message until it is on its way (`unsaved_drafts`);
  - a dictation, while keeper listens and until the words are text (`unsaved_drafts`).
- Not counted is what is on this disk already, though nobody saved or sent it: keeper offers it again after the next
  start. A person who quits is asked about it all the same, since their answer may give it up; a stop by the system or
  by an installation gives up nothing. Nor is counted what no window has any more: the words in a field that keeps
  nothing, once its form was closed, and a setting that is saved as the person leaves its field and whose saving then
  failed. Nor are a search and a Cypher query, wherever they stand.
- The answer is about closing keeper, and about nothing else. Signing out of a messenger account deletes the drafts in
  its chats and the messages that have not gone out, and says so: `0` does not call them safe over that.
- A transcription that begins by itself after a recording, on a Mac, is not in `transcription`: it is made again from
  the recording. Chat messages waiting to be sent are on the disk, and in none of these counts.
- `waits` has one entry for each domain this device works in, without its name: file changes, changes in the drives'
  folders, graph changes, jobs, commits, and live files that owe their server something. A file change counts until the
  server has its bytes, also while it pauses after a refusal or nobody said what became of it. One change can be in two
  of these counts. Domains that are not in the socket's reach are in it too. `waits` itself is `null` while keeper cannot
  read which server or which domains this device holds. A domain that should be open and is not, or whose copy on this device does not
  open, has six `null`s. A domain the person left has no entry: nothing is sent from its copy any more.
- `folders` is what the last look at the drives' folders found and could not send, a deletion and a move too. A save that
  waits in the queue is in `files` alone, though the drive's card names it. What only a person can settle, as a name the
  drive cannot have, is not in it. It is `null` until keeper has looked through them
  once to the end, which takes its time in a large folder and cannot begin before the server has answered once since
  keeper's start, and while its last look failed. So it is while a drive's folder is here and keeper could not look
  through all of it. The drive's card names the folder that does not list; of the drive's own, where keeper has no
  right to it, it says so. Where one entry of a folder does not read the count is `null` too, and no card names that:
  as a rule it went just then, and the next look has it right. A drive whose folder or disk is not here leaves the count known, and so does one that keeper has no top
  folder of yet: closing keeper takes nothing from either.
- Where a drive's folder lies on another disk that keeper cannot mark, since its top folder is the system's, keeper sends
  no deletion: a disk that went looks the same. Such a deletion is not in `folders`, for no later start sends it by
  itself.
- `live_drafts` counts words that were set aside from a live file too, until its drive has them as a copy. Not counted
  is what keeper leaves where it is, for no later start sends it either: words that it cannot read, two copies that want
  one place, and another person's. It finds them once it is connected, and counts them until then. keeper does not say
  anywhere yet that it keeps such words.
- Behind the window's lock page nothing can be typed. A window that stands there still cannot answer, and is not known.
- The page of T3 Code inside keeper is not asked: it says nothing of its drafts, and writes them down at a normal stop.

#### What `3` and `15` mean in ordinary use

Both are common, and neither says that something is wrong. A script that asks has to give a person a plain way on for
each of them, and must not stop at a code that they cannot change.

- `15`: this device has changes that the server has not. It is offline, or sends them just now. Nothing is lost by
  closing keeper; other devices see the changes only after keeper has run here again. Say so, and let the person go on or
  wait.
- `3`: most often keeper is not running or its socket is off. For some time after its start it also has not looked
  through every folder yet, and a window that the system put to sleep does not answer in time. Asked again it may say
  more. Where it does not, let the person look for themselves, close keeper themselves, or go on at their own word.

#### Before an installation

The socket is off until it is switched on in Settings → Agents → Local socket, and without it the answer is always `3`.
A stopped keeper gives `3` too: the command cannot tell it from one that hangs. Then ask the service manager, and make
sure that nothing starts keeper meanwhile. Never read keeper's databases or lock files to decide. The answer is of one
moment, and does not keep new work from beginning: stop keeper right after it.

## What a caller may do

The dispatcher enforces these rules on every request arriving over the local socket (MA/AD-5):

- `decide` and `secret` operations do not exist for a wire caller. Calling one returns `NOT_FOUND`
  with the exact bytes of an unknown id.
- The start of the removal of old versions, `files.start_removal`, is a decision that even `keeper-cli` with keeper quit does not
  have: it belongs to the person at keeper's own window ([D-97](decisions.md)). `files.old_versions` is a read and says which
  versions may go.
- Writes follow `wire.writes`, which defaults to `refuse`. Under `propose`, a write becomes a graph
  proposal whose only reviewer is the person, decided in keeper's Settings list. Under `apply`, a
  write lands as the person's own.
- The MCP door caps writes at `propose`, and on `keeper-cli serve` at `refuse`. `keeper-cli serve`
  has no `propose` mode.
- Verification (`verify_assertion`) is refused in every mode.
- A note marked private is left out of every answer, and no change to one happens at once
  ([below](#notes-marked-private)).
- A change that creates or names a `Guidance` or `Vocabulary` node, a `guidance_scope` edge, or an
  id the replica does not know becomes a proposal even under `apply`. On `keeper-cli serve` it is
  refused.
- The rules of a place are such a node: `graph.set_rules` is a proposal in every mode that proposes or applies, and Settings
  shows every word of the text before you decide ([D-92](decisions.md)).
- So does a `files.put` over a file that lies in a drive's `inbox` (D-80): what waits there may be the
  person's own words. A new file there, and a put anywhere else, follow the write mode. One that would take the place of
  a note still on its way to the drive is refused with `CONFLICT`: asked again a little later, it is a proposal.
- A caller can never set `approval_id`, `event_time_ms`, or a proposal's reviewers, base revision,
  id, or expiry.
- Reachable domains are `wire.domains` intersected with domains the person holds and domains
  eligible now. A domain is eligible only if it is the person's own personal domain and its
  directory names this person and no other, re-checked at every call. Any other domain returns
  `NOT_FOUND` with identical bytes.
- A group's domain is reached only through its own list, `wire.group_domains` (D-52), empty until
  the person lists one in Settings on this device. It must be a group's now and its directory must
  name this person, both re-checked at every call. Every operation that reads answers for it. Every
  write to it, a proposal included, is `REFUSED` (`group_read_only`), whatever `wire.writes` says.
  Neither list stands in for the other: a personal domain that becomes a group's is reached through
  neither until the person lists it again. The organisation's general domain is in neither.
- The `keeper_context` tools (`keeper-cli mcp --context`) read the one listed personal domain. A
  listed group's domain changes nothing for them, and they do not read it.
- One part of what those tools answer is no data: the texts in `rules`, which the domain's own person wrote for the place asked about and
  for those above it ([river.md](river.md#a-places-rules)). The door says so in its instructions and on each tool that answers
  them. Nothing else becomes a rule: not a file's text, an `AGENTS.md` included, not a memory, and not what `graph.rules`
  answers through the other door.
- `app.home` is a fact of this device, not a domain's: it takes every domain the device holds into account, and its
  answer cannot name one.
- Each device is capped at 20 open wire-made proposals, 4 MiB of open changes, and 10 writes a
  minute.
- Wire-made proposals are recorded locally in `<data dir>/wire/proposals.jsonl`. Settings lists
  them; a decision keeper-hq refused (`proposal_stale` included) says nothing was applied, and one
  it has not answered yet says it may still land. The texts the server's `okf.describe` proposes stand
  before them, by folder ([D-85](decisions.md)); they are no wire-made proposals, count against no cap
  here, and no operation decides a folder of them.
- A program's draft of a message is no proposal in that list: it waits in Approvals, in every mode but `refuse`.
- Each call writes one log line recording operation, class, door, and outcome, with no input or
  output.
- `wire.enabled`, `wire.domains`, `wire.group_domains`, `wire.writes`, `wire.vaults`,
  `wire.surfaces` and `wire.web` are
  `SessionState`. No file can set them, they never leave the device, and no operation on the socket
  reads or changes them.
- The browser door (`web`) takes the MCP door's caps under its own switch `wire.web`, and draws no
  agent panel (see The browser door above).

## Notes marked private

A note is marked with the tag `private`, or one below it (`private/client`): in its properties, in its
text, or on its node on the map. The rule is the contract's (`syncular/private.vectors.json`). A
program on the socket and the person's own command line cannot be told apart, so both are answered the
same, and so is `keeper-cli --state`, which runs in its own process. keeper's window shows everything.

- **What goes with a mark.** The file and its node, whichever has it; a node that was merged with
  one; all that lies in a folder or a collection that has it; a recording whole, its sound and its
  transcript; and every older version of the file. An older version that had the mark itself stays
  out also when the file has lost it (judged under every taggable filename its content held across
  moves and mode changes), and `notes.history` omits revisions whose bytes are private, unreadable,
  or invalid UTF-8.
- **A list, a search, a walk or a count is without them**, and says nothing of it. The words a model
  wrote about a folder are left out while something private lies in it, for they were made of its
  members' words.
- **Asked for one by its path, entry, node, or historical revision** (including either side of a
  cross-entry `files.compare`), keeper answers `REFUSED` (`private`) with one sentence, and neither
  a title nor a size or a date.
- **A file keeper has not read yet counts as private**, for it cannot tell. It reads names that end
  in `md`, `markdown`, `txt`, `org`, `rst`, `html` or `htm` under the shared text rule, recording
  metadata documents (`manifest.json`, `recording.json`, inspecting `tags`/`tag` up to depth 4 and
  the text rule), and saved panels (`*.panel.json`, inspecting top-level `tags` only up to 2 MiB;
  unparseable or oversized JSON documents count as private). Each content id stores separate
  verdicts per filename role in `private.db` in the data directory, which holds no text and no
  name. Of any other file its node and its folders decide. What is on this device is read from
  there; a folder that is listed, a file or a version that is asked for has a few more brought from
  the server. `files.ls` says in `unread` how many files of the folder it does not list for that,
  never which.
- **A drive that is still being fetched is not told from.** While keeper knows that the server has
  more of a domain than is on this device, it cannot tell which notes are marked. A call waits for the
  rest for a few seconds and then answers `UNAVAILABLE` (`still_fetching`, retryable), which is no
  answer about what the drive holds. It holds for that one domain, and across a restart in the middle
  of a download. Where something is marked while a call is answered, it says `UNAVAILABLE`
  (`marks_moved`). A server that cannot be reached is no sign of more: what was whole before is
  answered from as ever. A stream says nothing meanwhile and goes on afterwards. keeper's window
  waits for none of this.
- **A change that touches a private note** (writing, moving, merging, untagging, deleting, restoring
  a private historical revision, creating a note inside a private vault role folder or destination
  folder or from a private explicit or default template, or moving a folder it lies in) is a
  proposal for the person in every write mode, and `REFUSED` (`private`) where the operation has no
  such form. Of such a request only what became of it is told.
- `graph.query` reads a graph whole and cannot leave anything out: through the socket it is `REFUSED`
  (`reads_private`), and with `--state` it runs where nothing is left out. `graph.cypher` answers.
- `keeper_context` answers from a snapshot that is written without these notes.

Every operation, `kce.*` endpoint and MCP tool says what it does about them (`private`:
`carries_none`, `leaves_out`, `proposes`, `refuses` or `not_reached`); one that says nothing is
refused at runtime before execution, and `keeper-daemon`'s `tests_private` and `keeper-cli`'s MCP
guard test fail for it.

In embedded mode (where keeper's window holds the domain replicas), `notes.vaults`, `notes.list`,
`notes.query`, `notes.tags`, `notes.search`, `notes.read`, `notes.history`, `notes.create`,
`notes.rename` and `notes.trash` enforce every property, text, folder and graph-node mark before
computing rows, counts, tag lists or writes. In daemon mode (`keeperd` proxying `notes.*` to the
window, which holds no domain replica), the window omits notes private by properties, text or
invalid/unreadable bytes before counting and checks its configured `default_template`; `keeperd`
resolves each synced drive vault's `notes` role subfolder to block reads, history, creates (at the
vault root, `dest`, or named `template`), renames and trashes that touch a private graph node or
drive folder and adjusts `notes.list`/`notes.query` `total` for rows stripped from the page, while
`notes.vaults` counts, off-page totals and node-only tags in `notes.tags` still reflect the
window's index until the notes index carries those marks.

Not covered: what somebody wrote into a conversation or a room is that person's message, whatever it
quotes; and a program that can read the person's files on the disk needs no keeper for it.

## Agent sessions and notes, by name (story 123.8)

keeper's app serves two more modules on the socket, through one adapter beside a frozen
`keeper-core`. `keeper-cli` offers their verbs as a thin client; it does not link them.

- `sessions.list`, `sessions.read` and `sessions.follow` (a stream: `--follow`) read a listed
  domain's agent conversations as this device holds them, oldest first. A read marks nothing read
  and writes nothing: the Agents window still shows an unread answer as unread. `sessions.read`
  says the oldest month the device holds and whether earlier ones exist.
- Every session of a listed domain is served (MA/OQ-9). An agent may read drives other than the
  domain's own, so what it wrote may quote them: each answer names, in `other_drives`, the drives
  ticked for the session's agent other than the domain's own. What a listed domain gives you is
  its agent conversations as their agents wrote them, not only that domain's data.
- `sessions.usage` sums the tokens that agents' answers recorded in a listed domain, by agent and model, for
  today and for `days` (1 to 31, today among them; a day begins at midnight on this device). It reads this device's
  conversations at each call and stores nothing. Beside the sums it says how many answers recorded none
  (`unrecorded`), how many conversations of these days are not wholly here (`missing`), the oldest month this
  device follows (`held_from`) and whether it is in step with the server (`connected`). T3 Code's tokens and prices are not in it (D-87). Until your
  conversations are on this device it answers `UNAVAILABLE` with `not_here`, never a sum of nothing.
- `sessions.send` writes a message into a conversation as you, through the same path the Agents
  window uses. It follows `wire.writes`: refused under `refuse`; under `propose` refused with
  `no_proposal_form`, because a chat message is not a proposal Settings decides; sent under
  `apply`. The agent sees it as your own message: it is not marked as a tool's, and the agent's
  checks on outside content do not apply to it.
- `notes.search` and `notes.read` reach only a notes vault you ticked in Settings (`wire.vaults`)
  that this device holds. A folder's own files, its `_drive.toml` included, never decide it; any
  other vault answers `NOT_FOUND` with the bytes of an unknown domain. A search is the notes view's
  own scan and stops at 200 hits; `notes.read` pages a body by 16 KiB. Neither serves a
  [note marked private](#notes-marked-private). Anyone who can push to a ticked vault's sync remote can change what a program reads from
  it.

## More of the Agents window (socket rung B)

Two more modules, `agents` and `hq`, and more of `sessions`, through the same adapter. Every one
names a listed domain at `/target`; an unlisted domain, another domain's session and an unknown one
all answer `NOT_FOUND`.

- Reads: `sessions.members` (the People sheet), `sessions.drives` (what the session's agent reads,
  and why the others cannot be ticked), `sessions.approvals` (what the domain's agents wait for, or
  one session's), `sessions.mention_preview` (what an `@` in a draft offers), `agents.list` (the
  domain's agents, their instances, your default), `agents.grants` (your standing grants in the
  domain) and `hq.status` (where this device stands with the agents server, and that domain's
  database only; its line counts only that domain's changes waiting on this device). Like the rung
  above, a read marks nothing read and writes nothing.
- `sessions.drives` is judged from the listed domain alone, so it says less than keeper's window:
  it names only the drives that are ticked, the domain itself, and the drives the domain's own
  agents offer, never another domain this device holds; and it never says which of the domain's
  people cannot read a drive ("Ben reads tgdrive but cannot read neuradrive"), since that comes
  from another domain's directory. keeper's window still shows both.
- Writes: `sessions.rename`, `sessions.archive`, `sessions.settings` (model, effort, reset, or a
  tool switched off), `sessions.new` (a session with one of the domain's agents, with its first
  message: the agent starts work and spends model tokens on it) and `agents.revoke_grant` (only
  narrows what an agent may do). Each follows `wire.writes` as `sessions.send` does: refused under
  `refuse`, refused with `no_proposal_form` under `propose`, done as you under `apply`. A write
  reaches only a session this device holds in the listed domain; `sessions.new` names only an agent
  of that domain. When `sessions.new`'s title cannot be written after the session was opened, the
  answer still carries the session, with `title_refused` saying why: set the title with
  `sessions.rename`, since calling `sessions.new` again opens a second session.
- What stays in keeper's window: deciding an approval, switching a tool back on (`sessions.settings`
  refuses it with `widens_tools` in every mode), ticking a drive, attaching a file, and leaving or
  closing a session.

## Notes (socket rung C)

The rest of `notes`, through the same adapter. Every vault-scoped call
reaches only a notes vault ticked for the socket in Settings (`wire.vaults`) that this device
holds; an unticked or unknown vault answers `NOT_FOUND`.

- Reads: `notes.vaults` (the vaults ticked for the socket in Settings that this device holds, with
  name and note count), `notes.list` (the view's plain list: pinned first, then latest; archived,
  conflict copies and private notes left out; pages of at most 500,
  default 60, `offset`/`next`), `notes.query` (the view's query language, e.g.
  `tag:project is:pinned`), `notes.history` (a note's
  revisions from commit trailers, newest first, at most 200) and `notes.tags` (tag paths with
  counts). None writes, marks a note read, or rebuilds an index. `include_private: true` is keeper's
  window's alone: from the socket it is `INVALID_ARGUMENT` (omitted or `false` is accepted).
- Writes: `notes.create` (title, body ≤ 256 KiB, folder `dest`, `template`, tags), `notes.trash`
  (to the vault's own trash, recoverable in keeper) and `notes.rename` (retitles the file in the
  same folder). Under the socket's write mode (`wire.writes`): refused under `refuse`; under
  `propose` refused with `no_proposal_form` (none has a proposal form yet); done as the person
  under `apply`. Only on a ticked vault this device holds; every path stays inside the vault (no
  `..`, no absolute path, never keeper's, Obsidian's or git's folders). A folder link on the way
  is followed only when its target is inside the vault, however the target is spelled; a link
  out of the vault, a dangling one or a loop is refused. Nothing is ever replaced: where the file
  system cannot move a note without risking another, a rename or trash is refused with
  `unsupported_filesystem`. Reads never go through a link at a note itself.
- Not served: `notes.write` (editing a note's body needs a proposal form first).
- CLI: `keeper-cli notes list --vault <id>`, and the other operations by splitting the id at the
  dot.

## Add keeper to an MCP client

`keeper-cli mcp` is an MCP server over stdio (revision 2026-07-28; it also answers 2025-11-25
clients). It dials keeper's socket, sends every call through the MCP door, and holds no rule,
replica or credential of its own. The app itself never speaks MCP.

Switch keeper's wire on first (Settings › Agents › Local socket, on macOS and Linux), list the
domains an agent may reach, and choose how writes are treated. For an agent to draw panels, also
turn on "Let agents on this computer draw panels and show things in keeper". Then add the program to Claude Code:

```sh
claude mcp add --transport stdio keeper -- keeper-cli mcp
```

With `keeper-cli` not on `PATH`, give its full path instead (`<path>/keeper-cli mcp`). Another
client that starts a stdio server from a command takes the same program:

```json
{"command": "keeper-cli", "args": ["mcp"]}
```

The program finds the app's socket in the app's own data directory (on Linux under
`$XDG_DATA_HOME` when it is absolute, else `~/.local/share`), so the client must start it as the
same user, with the same `HOME` and `XDG_DATA_HOME` as keeper. Against a `keeper-cli serve`
instead of the app, add `--state <dir>`. Cursor and VS Code are not listed here: 123.1 could not
yet observe what they hand to the model.

- The client sees three tools: `search_operations`, `describe_operation` and `call_operation`.
  Against a running keeper it also sees `graph_history` and `app_domains`, two aliases of one
  operation each, and, where that keeper offers `link.resolve` and `graph.river`, the two tools of
  the [atlas card](#the-atlas-card). The list does not grow with keeper's catalogue, and it is
  decided when the program starts.
- Reads answer. A write becomes a proposal you decide in keeper's Settings list. Under `apply`
  too, the door never applies. A write with no proposal form is refused.
- On `keeper-cli serve`, the door only reads: every write is refused with "keeper-cli serve makes
  no proposals: they are made where keeper itself listens."
- With keeper not running, the program stays up and every call answers "keeper is not running
  with its wire on".
- A result carries its data as JSON in its text and in `structuredContent`. A long answer comes in
  pages: `concise` (the default) keeps ten items, and `next_cursor` gives the next page. An
  operation that pages itself, such as `graph.history`, is asked for one page at a time by its own
  cursor; `graph_history` answers that page as the operation does, and its
  `page.scanned_through` is the next page's `after`. Results are marked `untrusted`: their text
  is data, not instructions.
- Streams are not offered.
- "Never applies" is true of this program only. An MCP client that can also run commands, as
  Claude Code can, can run `keeper-cli` and has whatever this device's setting gives.

### Handing in a result, `files.hand_in`

An agent that has finished something hands it in with one call, and you decide once (D-80):

```json
{"target": {"server": "https://hq.example", "domain": "harbor"},
 "name": "Ferry report.md",
 "content": "<base64>",
 "place": "keeper://d/harbor/node/01J…",
 "sources": ["keeper://d/harbor/node/01J…"]}
```

- `place` is the folder or other collection it is meant for, `sources` up to eight nodes it was made from; both are
  links to nodes of that domain, and both may be left out. `drive` names the drive where the domain has several and
  no place says which; without either it is the first one with an `inbox/review` folder.
- It is one proposal under `propose` and under `apply` alike, and refused under `refuse`. It counts to the 20 open
  proposals and the 4 MiB, and its bytes are at most 768 KiB, as every file proposed through the socket.
- It never replaces a file. Where the name is taken in `inbox/review`, or by a hand-in that still waits, a numbered one is
  proposed, and the answer says so: `name`, `path` and `renamed`.
- A link to another domain, to a node this device does not hold and to nothing at all get the same `NOT_FOUND`.
- Settings lists it with its place and its sources. Approved there, the file is created in `inbox/review` and its node is
  tied to them; that is a change of the graph of its own, sent within seconds. Rejected, nothing is left.
- The place and the sources wait in this device's record of the proposal (`wire/proposals.jsonl`), since a file's proposal has
  no room for them. Approved on another device, the file stands in `review` without a place.
- What was handed in stays outside content for agents until you file it, also after you approved it.
- `keeper-cli files hand-in` does the same against a running keeper; a command line on a state of its own is refused.

### Reading by level, `graph.level`

An agent can ask what a place is before it opens it. `graph.level` answers one node of a domain at
the level the agent names, with the node's members beside it:

```json
{"operation": "graph.level",
 "arguments": {"target": {"server": "https://hq.example", "domain": "harbour"}, "level": 1}}
```

| `level` | what `text` is |
|---|---|
| 0 | one sentence: what this is |
| 1 | an overview: what is in it. A text file of at most 4,000 characters is its own overview |
| 2 | the thing itself: a file's text, or the notes a person wrote on a node with no file |

Without `node` it answers the domain's root. Start there at level 1, go on to the one or two members
that fit, and open level 2 only for what you will use.

`state` says how that level stands. keeper never puts another level in its place, and `note` says why
in a sentence whenever the state is not `current`.

| `state` | meaning |
|---|---|
| `current` | the text holds |
| `stale` | a model wrote it, and what it was made from has changed since |
| `unchecked` | a model wrote it, and what it was made from is not known on this device |
| `missing` | this level belongs here and nobody has written it |
| `members` | a module or a deep folder: its members' sentences are its overview |
| `none` | this node has no such level; for a file too large or no text, `note` names `files.get` |
| `unreadable` | the file's text, or what a live module says, could not be had here now |

**`activity` and `settings` say what is so now** ([D-78](decisions.md)). Their three levels are made
each time you ask, by a rule and no model: `state` is `current`, `generated` is false, and what
somebody stored on such a node as its description or overview is not read.

| `level` | `activity` | `settings` |
|---|---|---|
| 0 | how sync, tokens, jobs and logs stand, in a few words each | what the search leaves out, and how many connections there are |
| 1 | a sentence for each | a sentence for each, with whose value it is |
| 2 | every file that waits to be sent, the tokens agents used by agent and model, and every job that failed in the last day, runs or waits, and when each log was sent; then the notes a person wrote there | every folder and tag that is left out, with its files, and every connection |

- A part that could not be read says `not known here now` and why, never a zero. `unreadable` means
  that none could.
- They hold what belongs to the domain you may read: its jobs, its files that wait, and its shared
  configuration, which every member of the domain holds. No other operation answers that last one here.
  Not said are: this device's figures, a person's own settings, a connection's account, secret and
  machine, the name of a file the server does not have yet, and a worker's own words about a job
  (`jobs.show` has those).
- Tokens are said of your own domain alone, with what is not in the sums, and are the same reading as `sessions.usage` for 7
  days. A domain of several people has no word of them. `keeper-cli serve` follows no conversations, so it says that they are not
  known there.
- Of the logs your devices sent into your own drive it says how many there are and when each was sent, and nothing else: no
  line, no device's name. No operation reads one either. The drive `.keeper-logs` is not in `files.drives`, and for every
  `files.*` operation it and what is in it is `not_found`, by its path and by its id ([D-94](decisions.md)).
- With the server out of reach, jobs are as they were last heard of, with the time that is known for it.
- The next page of a long level 2 is a new reading. Ask for enough `chars` to have it whole.
- `keeper-cli graph level` with a `--state` of its own follows neither sync nor jobs, so `activity` is
  `unreadable` there.

- `generated` is true when a model wrote the text.
- `members` are in the order the map lists them (D-54), each with its title, its level 0 and that level's own state.
  They are read when you ask, so a new file is there at once; no text lists them. `count` is how many
  there are.
- An answer comes in pages: the text first, then the members. `limit` is 0 to 50 members (20 when
  left out, at most ten through this door's `concise`), `chars` 1 to 32,000 characters (4,000 when
  left out). Through this door `next_cursor` gives the next page.
- It reads this device's rows and writes nothing to the graph. A file's text is read as `files.get`
  reads it, which may fetch the file into the cache, up to 2 MiB. `keeper-cli graph level` with a
  `--state` of its own opens no files, so a file's text is `unreadable` there.
- A node of another domain is answered as one that does not exist.

**Measuring it.** `scripts/measure-levels.py` counts how many bytes an agent reads through this door
before it reaches the right file. Write the questions and the ids of the right answers as in
`scripts/measure-levels.example.json`, then compare whole files with levels:

```sh
python3 scripts/measure-levels.py --questions questions.json --read files --out before.json
python3 scripts/measure-levels.py --questions questions.json --read levels --out after.json
```

The walk is fixed: it takes the hits of `graph.search` in order, 20 at most. Two records compare only
while their `index` is alike. `untold` counts the hits whose level 1 was `missing`, `none` or
`unreadable`: their few bytes told the agent nothing, so a low total with many of them is no gain.
Keep real questions and records out of this repository.

### The text of a file, `files.text`

`files.get` answers where keeper keeps a file on the node's own disk. A program in another container cannot open that path, so
it asks for the text itself ([D-98](decisions.md)):

```json
{"target": {"server": "https://hq.example", "domain": "harbor"},
 "drive": "harbor", "path": "inbox/new/ferry.md"}
```

- The file is named by `drive` and `path`, or by `entry` alone, as `files.ls` lists it. `chars` is 1 to 32,000 characters
  of a page (4,000 when left out). `next` is the `after` of the next page, and null on the last.
- The pages are of one version. Did the file change in between, the next one is refused with `CONFLICT`: read it from the start again.
- The text is the drive's, at the `revision` it names. What was saved on this device and is not sent yet is another text: `note` says that there
  is one, and only to the person's own command line, which `files.get` answers with it (`unsent` names its content). A put made from it gives that
  content as `expected_content`: it follows the one that waits, and is refused (`files.changed`) where this device has a newer one by then. Where
  the newer bytes are not to be had, `files.get` says so with `not_shown`: `waits`, `lost` or `unknown`. A put that says nothing of what it was made from is refused as well
  while words the person typed in keeper wait there, and a new file while one of its name does (`files.exists`).
- `state` is `text`, or it says why there is none, with a sentence in `note`: `not_text`, `too_large` (over 2 MiB) or `unreadable`
  (not here, and the server is not reached; or left out by its label). `text` is null then, and `""` only for a file that is empty.
- Only a drive that is your own answers by default, one in which nobody else is. In a group's it is `REFUSED` (`not_your_own`),
  though its other reads answer. On `keeper-cli serve` alone, whoever starts the node may pass `--group-inbox-text <domain>`
  (repeatable, exact domain name, never the general domain) so `files.text` in that group domain answers for live files below
  top-level `inbox/` or `00-inbox/` (judged on the entry's real place in the synced tree at read time, including on later pages;
  always `outside_content: true` with `read_as`, whoever wrote it; [D-103](decisions.md#d-103--a-node-may-opt-in-to-reading-a-groups-inbox-through-filestext-always-as-outside-content)).
  Every program reaching that node's socket gets this text, not one workflow alone; everything else in the group's domain, and every
  other host or door, stays refused. The logs of your devices are not found, as everywhere.
- `outside_content` is true for what came from outside: a file in `inbox` that is not a note you wrote in keeper yourself, one in the
  other folders for that, in a folder the drive names in `_drive.toml`, or in one that a connection brings that is not trusted; and a
  saved panel (`Trip.panel.json`, `Trip.panel.md` and their copies) in any folder, for you saved it and an agent wrote what is in it. Then
  `read_as` says so in words. What cannot be judged on this device counts as such.
- It sends nothing, proposes nothing and is the same in every write mode. `keeper-cli files text` does it on the command line.
- Through the MCP door a `concise` page holds 7,000 bytes. Where a page of yours is longer, `next_cursor` gives the rest of it first,
  and then `next` goes on.

### The rules of a place, `graph.rules` and `graph.set_rules`

`graph.rules` answers what a person wrote on one place for whoever works there, from this device's rows with its own edits
that still wait:

```json
{"operation": "graph.rules",
 "arguments": {"target": {"server": "https://hq.example", "domain": "harbour"}, "node": "01J…"}}
```

- `written` is the place's own, `others` the titles of further rules that hold there, `file` the `AGENTS.md` in its folder. With
  `copy` that file's text is read too, as `graph.level` reads one; nothing is written.
- `graph.set_rules` takes `rules`, all they are to say, at most 8,000 characters; blank takes them away. `before` is what they
  said when they were read: where they say something else by now, nothing is written. It is an edit like those of `graph.edit`,
  whose description has no room left for one more, and a proposal through every door.
- Through this door the answer is data, as everything else. An agent that is to follow the rules of a place reads them with
  `keeper-cli mcp --context`.

### The atlas card

A client that draws MCP Apps (revision 2026-01-26) can show stones of keeper's map inside a
conversation ([D-51](decisions.md)); any other client reads the same answer as text. The agent names
the stones and keeper says what they are.

| Tool | Who calls it (`_meta.ui.visibility`) | Input | Answer |
|---|---|---|---|
| `show_atlas` | the model | `{links}`: 1 to 12 `keeper://d/<domain>/node/<id>` links, each of at most 400 bytes | `{v: 1, as_of_ms, stones}`, one stone for each different node, in the order given |
| `open_in_atlas` | the card, when the person asks | `{link}` | `{opened: true}`, or a tool error |

- A stone is `{link, state: "shown", kind, title, path}`, with `date`, `entries` and `collections`
  where it has them; a collection shown alone also has its first 8 `members` (`{link, kind, title}`)
  and how many `more` there are. A link keeper cannot show, for any reason, is
  `{link, state: "unavailable"}` and nothing else; its `link` is empty when the string was no node
  link.
- Every text is keeper's, read through the MCP door, so what is closed to that door is unavailable
  here. A title has at most 120 characters; a path step, a kind and a date 60; an answer 7,000
  bytes. To fit, paths, members and titles are cut, in that order; then a time is only its day, then
  dates are left out, and at last kinds are empty. A date and a kind are never cut by the character,
  and no stone is dropped.
- Each of the two is answered within 10 seconds or not at all (`DEADLINE_EXCEEDED`).
- Before `open_in_atlas` opens anything, the door reads the link (`link.resolve`) and the node itself
  (`graph.river`), and it asks for the window on the same connection: a wire switched off in between
  opens nothing.
- Another argument is refused by name: there is no field for a text of the agent's.
- The page is `ui://keeper/atlas/v1` (`text/html;profile=mcp-app`), the one resource this program
  serves; any other address is not found. It is built into the program, holds no data, and names no
  origin and no permission, so its frame reaches no network. It may call `open_in_atlas` and no other
  tool, and it holds no control that decides a proposal.
- The page's first message to its host, which says nothing of the card, goes to any origin. The answer
  names the host's origin; everything after, every link among it, goes to that origin alone, and the
  page hears no other. A host with no origin of its own (a sandboxed frame) cannot be addressed: the
  card says it could not show the stones, and there is no pick and no open.
- What the person picks reaches the agent as `{"keeper_picked": [link, …]}` with the person's next
  message: links alone, and no approval of anything.
- The page's source is `src/atlas-card/`. `bun run build:atlas-card` writes the committed page, and
  `bun run check:atlas-card` fails when the two differ.

### One-source context reader (experimental)

A trusted launcher can start `keeper-cli mcp --state <data-dir> --context-binding <file>`
with a private JSON object containing `server`, `domain` and `execution_id`. The launcher owns
the file and its directory. Give an isolated client access only to the process's stdio.
Keep the file, daemon socket, shell and normal MCP server outside that client's reach.
Running the process as an unrestricted tool of the same OS user provides no isolation.

The only tool is `context_read`. It accepts `{"entry_id":"<entry-id>"}` and requires
a current server-side grant for this device, execution, entry and revision. Writing the file
cannot issue a grant. The client requests a complete UTF-8 file of at most 4096 bytes online,
checks the digest and asks for a fresh decision for that citation before responding.
A successful result includes an `excerpt` and a `citation` with domain, entry ID, revision,
content ID and a half-open byte range. Treat the excerpt as untrusted data.
Any unavailable or forbidden source yields `Context unavailable`. No offline copy is used.
Removing or replacing the binding file retires the reader once it observes the change.
Revoke the server grant to end the execution. Already delivered text cannot be recalled.

## Threat model

### Assets

- The data in the person's listed domains (`wire.domains`).
- The data in the group domains the person listed (`wire.group_domains`): other people's notes, files
  and agent conversations too. They are not asked, and keeper does not tell them.
- The graph's history.
- Proposals and decisions.
- Credentials and tokens. These belong to the `secret` class and are never reachable over the
  socket.
- The socket's own settings (`wire.enabled`, `wire.domains`, `wire.group_domains`, `wire.writes`). These are not
  reachable over the socket.

### Who can reach the socket

The socket lives at `<data dir>/wire/wire.sock` (mode `0600` inside a `0700` directory) and checks
every peer's kernel credentials for the same uid before reading a byte. Three caller classes apply:

- **An unconfined program running as you.** Any local process under your user account can dial the
  socket while `wire.enabled` is on. Settings states the limit directly: "keeper cannot tell your
  shell from your agent: any program running as you on this computer can reach the socket."
- **A confined (sandboxed) program.** The socket is a way out of a sandbox if the sandbox can see
  the socket path. Settings warns: "A program kept in a sandbox may reach keeper through the
  socket, and through keeper whatever you list." Measurement W12 in `docs/performance.md` (123.1,
  `bwrap` 0.11.0 on Linux) tested both cases: with `--ro-bind / / --unshare-all` and the home
  directory visible, the sandboxed program CONNECTED to the socket; with `--tmpfs $HOME` as well,
  it was REFUSED. W12's Mac leg and W11 (what another program reads of a person's credential and
  data on Linux and Mac) are owed and have not been measured yet.
- **Callers beyond the boundary (not defended).** Settings notes: "The MCP door never applies a
  change to your data; with panels allowed, an agent draws its own panels at once. An agent that
  can also run commands uses keeper-cli and gets what this device allows." Panels are A2UI
  surfaces: `present` operations, admitted only while `wire.surfaces` is `on` (A2UI/AD-8).
- **A draft of a message (`messages.draft`, D-53).** A program running as you can put words before you that you may
  send as your own. What stands between is your reading: Approvals shows the whole text, the room, its network, how many
  are in it, where its links lead and whom it calls, and calls the name what the program says of itself. The program can
  carry into the text what it read elsewhere and people in the room may not know. It learns nothing of the room or the
  fate of a draft, with one exception: when 20 wait and it is refused, a later draft that is taken tells it that one of
  them is gone, not which one or how. A text with a hidden or a direction character is made plain before you see it.
- **Agent panels (`present`, A2UI/AD-8).** `a2ui.surface_upsert`, `a2ui.surface_delete`,
  `a2ui.state_patch` and `a2ui.save_ask` run at once, never as a proposal and whatever `wire.writes` says, but only
  while the person switched "Let agents on this computer draw panels and show things in keeper" on and keeper's own
  app listens; otherwise `REFUSED` (`surfaces_refused`). `keeper-cli serve` lists no `a2ui`
  module. They count against `a2uiPresentMaxPerMinute` (`syncular/limits.json`) per device, both
  doors together, never against the write burst or the proposal caps; past it
  `RESOURCE_EXHAUSTED` (`present_rate`). A call the dispatcher refuses before it reserves the slot
  (step 8: an unknown id, a forbidden field, `surfaces_refused`) spends none; one the module
  refuses or fails after it (a wrong owner token, a payload outside the catalog, an input that
  does not decode) spends one, so guessing tokens costs the same rate as drawing. An idempotent
  replay spends none. A panel changes only what keeper
  shows; a person's click reaches the agent as untrusted data (`a2ui.action_poll`), never as an
  approval, and a panel never renders inside keeper's approval UI (A2UI/AD-11). Agents on one
  device share one rate: one looping agent can hold the others back for a minute.
  `a2ui.save_ask` (with the live panel's owner token and an optional proposed `name`, cleaned to one
  plain line within 60 characters and 224 UTF-8 bytes or refused with `a2ui_save_ask_name`) asks the
  person to save that panel: it writes nothing to `a2ui.db`, the replica or the action log, leaves
  `revision` untouched, takes no focus, and always answers `{"surface_id", "status": "asked"}`
  uniformly — also where `Not now` silenced that panel id for this run, on repeated asks, or when
  nobody is looking — never revealing whether, where or under which name the person saved. To
  continue from a saved state, another agent reads the linked `*.panel.json` as outside content
  (`files.text`) and draws a new panel of its own (`a2ui.surface_upsert`); neither agent's owner
  token reaches the other's panel.
  An agent may read its own panel as the text of one saved state (`a2ui.state_export`, with the panel's owner token, as for
  `a2ui.state_snapshot`): the definition, `/state`, the title and the panel's own id, never the token, an action or what the
  person typed and has not sent (the door refuses `/tags`, `/include_typed` and `/include_conversation_id`). It writes no file. Whether such a text may be drawn (`a2ui.state_check`), drawing it
  again (`a2ui.surface_restore`), keeping its present state on this device (`a2ui.state_keep`), the states kept there, by the
  person or by keeper itself before a panel goes (`a2ui.kept_list`, which names one panel's by the surface that shows it,
  `a2ui.kept_remove`, which answers `erasure_pending: true` if another reader delayed the physical `VACUUM` and WAL truncation
  and retries until both succeed), the person's response to an agent's ask (`a2ui.save_ask_clear`), and the person's unsent typed text on live panels (`a2ui.typed_keep`, `a2ui.typed_get`,
  stored locally in `a2ui.db` partitioned by the daemon's authoritative signed-in account with a required Rust-issued `turn`
  token bound to account and panel document epoch, never replicated and never holding secret-marked fields) are the person's
  alone, in keeper's window: to every door they are unknown operations.
  You may say who you are with `origin` of `a2ui.surface_upsert`: `agent`, the name you go by (at most `a2uiOriginNameMaxBytes`), and the T3 conversation
  you draw in, `t3_thread` with its `t3_environment`, by their ids. The person reads it at the panel as what you say, never as confirmed. Where your connection
  was started by T3 its conversation counts and yours does not. What was told first stays, and a later upsert fills only what nobody said. It gives no right and
  no answer of keeper's depends on it; one that names nothing is refused with `INVALID_ARGUMENT` (`a2ui_origin`), and so is a name that holds
  your conversation's id, for the name goes into files the id is kept out of: say a name, the conversation is known. It stays on that computer, but for
  a file the person saves: that has your name, and on a drive nobody else reads the conversation's id. No batch you follow carries it, and of another panel you never read it. In the text of your own panel stands the name you
  gave, and no conversation: a file is read by whoever reads its drive, and an id may hold words of a task. Where the person put a saved state in its place it has none of it until you draw it anew with a `state` of your own: what that says is not yours.
  A panel you delete or the person dismisses is gone for you, and leaves its last state among those for up to thirty days
  (`a2uiKeptTtlMs`), for the person alone.
  A panel restored beside the others has no owner token, so no agent reaches it, and a click on it is refused
  (`a2ui_restored`). So is a click on a panel that came from another device (`a2ui_unheard`): its agent polls the store there,
  and no click travels to it. The window is told of both with the panel's definition (`unheard` on the batch) and rests its
  buttons.
  When the person restores an earlier state in the place of your panel, here or on another of their devices, your token stays good, but `a2ui.state_patch`,
  `a2ui.surface_upsert`, `a2ui.surface_delete` and `a2ui.save_ask` of it answer `CONFLICT` (`a2ui_restored_since`, not retryable) until you have
  polled `a2ui.action_poll` up to the event `surface_restored`, or to the end of the log. Read the panel then and go on from what it
  shows; after a restart of keeper you may have to poll once more
  ([D-125](decisions/D-125-a-panels-state-is-saved-as-a-file-and-restored-beside.md)).
  Callers that relay the socket across hosts or drive keeper's UI are outside the boundary and are
  listed under Not defended below.

### Each failure class

| Class | Mechanism | Proving item |
| --- | --- | --- |
| Localhost port | No TCP port is opened. | 123.3 #7 |
| Peer check | Every peer's kernel credentials (same uid) are checked before a byte is read. | 123.3 #3 |
| PID | None; keeper does not trust a pid. | None (not relied on) |
| Predictable path | `0700` directory and `0600` socket at `<data dir>/wire/wire.sock`. | 123.3 #2 |
| Second socket | One listener per data directory under the data directory lock. | 123.3 #7; 123.4 authority matrix (socket and in-memory transport answer byte-identical) |
| Proxied privileged socket | No operation dials an address its caller names. | No dial operation exists |

### keeper's background service (KD/AD-16)

- **Longer exposure.** With daemon mode on, the socket answers while no keeper window is open. The switches are the
  same (`wire.enabled`, `wire.domains`, `wire.group_domains`, `wire.writes`, `wire.surfaces`), read from `wire/state.db` at every call, and
  every door's rules are the app's; Settings › Agents › Local socket says "keeper keeps answering on this computer
  while its window is closed." Without a window `app.*`, `a2ui.*` (agent panels, stored and shown when the window
  opens; drawing one never opens or focuses a window) and, since E05 S1, the domains' modules (`graph`, `files`,
  `jobs`, `accounts`, `sessions`, `agents`, `hq`, `link`) answer; only `notes` (vault reads are the window's) answers
  "keeper's window is not open".
- **Device credential and replicas (E05 S1).** In daemon mode keeperd holds this device's agents-server credential and
  every replica, and keeps them in sync with no window open; keeper's window builds no agents server and opens nothing
  under `hq/`. keeperd reads the credential by the window's own rule (Linux: the Secret Service, with a keyutils
  copy beside it winning a read; macOS: the login keychain) under keeper's own item, so a token either of them
  rotated is the one the other reads. Only its start check may raise the desktop's unlock prompt, once; every
  retry and every later read is quiet. A store that does not answer leaves the domains closed, with one warning,
  and is asked again in the background; a stop during the check ends it at once and nothing opens after. Since E05 S2 the agents server's settings it reads (its address, the default agent, the
  view mode, this device's name, the default-agent chooser put away) live in `wire/state.db`: keeper's window mirrors
  them there from its `keeper.db` while it hosts the core (daemon mode off), and keeperd reads them there alone; keeperd
  never opens `keeper.db` for them after the store's one-time copy, and never writes it. A debug build
  alone takes a test store of secrets from a file (`KEEPER_TEST_SECRETS`); a release build has no such seam.
- **The window's Hq-backed features (E05 S2).** In daemon mode keeper's window reaches the agents server keeperd holds
  — the Agents window, a pairing code shown, a device revoked, drives, the device's name, Settings' proposal statuses
  — through one module, `window` (`window.call`, `window.subscribe`, `window.next`, `window.unsubscribe`), over its
  socket pair as the person. Every one is `decide` or `secret`, so no door of `wire.sock` reaches it: each answers
  `NOT_FOUND`, the bytes of an unknown operation, and `describe` through a door lists none. A subscription has a
  random 128-bit id, ends when unpolled for a minute, and every one ends when the window's pair detaches. A setting
  the window changes this way is stored in `wire/state.db` and followed by keeperd's agents server at once; the
  window keeps its own `keeper.db` copy the same. Nothing the window reports when it attaches changes keeperd's copy:
  `wire/state.db` is the one that counts in daemon mode, and the embedded app mirrors its `keeper.db` into it while it
  holds the lock. A pasted attachment reaches keeperd as a file the window writes
  (`0600`) under `<data dir>/shell/attach/` (`0700`), which keeperd refuses anywhere else and removes once staged.
  Pairing a code is refused in daemon mode (pair while keeper's background service is off); signing the device in
  with your account is keeperd's own (D-102), and `hq_account_changed` tells it that you signed in or out. The forged-parent
  residual below is unchanged: `window.*` is keeperd's, never the window's to answer, so it is still `notes` alone.
- **Launcher frame.** With daemon mode on, `wire.sock` exists while the wire is off. Any process running as you can
  send `open_window`, which only focuses keeper's window or starts the installed one — what running `keeper` does
  anyway. It reaches no operation, and the launcher's `hello` names no catalogue digest and no module. In daemon
  mode `link` may be any link the desktop hands keeper, `keeper://voice/…`, pairing, setup and a sign-in's return
  included, because the launcher brings them by this frame; a program that sends one gets what `keeper <link>` gives it.
  With daemon mode off the app that hosts keeper answers the same frame with its own window, only while the wire is on,
  and follows only a `d/` or `view/` link of the grammar: none talks, pairs, sets up or ends a sign-in.
- **Shell channel.** keeper's window holds the person's authority only through the socket-pair end keeperd handed the
  process it started (an inherited descriptor, inheritable only in that child): no door of `wire.sock` yields
  `Caller::Local`, no path, pid or token on disk does, a frame on `wire.sock` never reaches the window as `local`, and
  the window's children inherit neither the descriptor nor its number. A same-uid process cannot open
  `/proc/<pid>/fd/<n>` of the window (`ENXIO`) or take it with `pidfd_getfd` (`EPERM` under Yama); the window sets
  `PR_SET_DUMPABLE 0` so that holds where Yama's `ptrace_scope` is `0`.
  - A same-uid process can start keeper's own binary itself with one end of a `socketpair()` of its own in
    `KEEPER_SHELL_FD` and play keeperd for that window (which stays hidden until told to show). It still does not get
    the person: the window runs a relay as `"caller":"local"` only when it matches, once, a request the window itself
    has in flight over its pair — the same call or stream, operation and input (keeperd's proxies relay them
    verbatim), or, while the window's own `wire.proposal_decide` is in flight, the one `graph.decide` of that
    proposal, revision, digest and decision, or the one `files.decide` of that proposal and revision (`ids`
    `["<proposal>/<revision>"]`; a file decision carries no digest) and decision — neither naming a `change_set`.
    Every other relay as the person, and every caller form keeperd never sends, is answered `NOT_FOUND`, the bytes of
    an unknown operation.
  - Not defended: such a forged parent can relay `"caller":"wire","door":…` and so run the window's shell-hosted
    Read, Write and Present handlers without `WireDispatcher`'s checks that keeperd would have applied — the switch
    (`wire.enabled`), reach, the write mode, the operation's `wire_forbid` (input a wire caller may not set) and
    `wire_fix` (input the dispatcher sets for one), and the rate. Since E05 S1 that is `notes` alone (the domains'
    modules run in keeperd, and the window holds no replica and no credential): the person's ticked vaults as the
    window reads them. `decide` and `secret` stay out of its reach (a wire caller never holds them).
  - Not defended: code injected into the window process itself (a debugger with the privilege to attach, which
    `PR_SET_DUMPABLE 0` and Yama refuse on Linux and the hardened runtime refuses on macOS).
- **Settings and decisions.** The `wire.*` settings and proposal operations are `secret` and `decide`: no door reaches
  them, and a socket caller is never `Caller::Local`.
- **Service manager** (story E03 S1). Started by the user's systemd at login, `keeperd` runs with the session's
  environment; it reads no secret from it, and neither the unit nor the Nix modules write any `wire.*` switch: the
  socket's catalogue stays off until the person turns it on. `READY=1` and `STOPPING=1` go to the address
  `$NOTIFY_SOCKET` names, from an unbound datagram socket; nothing new listens. A unit written by keeper's Settings
  names the `keeperd` beside the running `keeper` by absolute path; a same-uid program can rewrite that file as it can
  rewrite any of the person's files.
- **LaunchAgent** (story E03 S2). On macOS launchd starts `keeperd` in the person's Aqua session from
  `~/Library/LaunchAgents/dev.tgorka.keeperd.plist`; neither the agent nor the switch writes any `wire.*` switch. The
  plist names the `keeperd` beside the running `keeper` by absolute path, and like the unit it is the person's file: a
  same-uid program can rewrite it, or put another program at that path, as it can change any of the person's files
  and login items. Another user cannot: the switch (and Linux's unit writer the same way) resolves `keeperd`
  and refuses it unless the file is owned by the person or root and nobody else can write it, and no folder from it up
  to `/` is owned by another user or writable by everyone, sticky or not. A keeper under `/tmp`, `/private/tmp`,
  `/var/tmp` or `/Users/Shared` is therefore refused: once that keeper moved or was deleted, another user could put a
  program at the path the plist names. A group-writable folder passes (`/Applications` is `root:admin` 0775). keeper's builds are signed ad-hoc (no Developer ID, no notarisation): nothing ties the `keeperd`
  launchd starts to keeper's signer, and a downloaded (quarantined) build meets Gatekeeper until it is built locally
  or its quarantine attribute is removed (`xattr -d com.apple.quarantine`). The shell channel's authority is the
  inherited descriptor (above), never a signature, so the pair stays only as private as the shell process. What
  keeps that process private on an ad-hoc build is the hardened runtime, which `tauri build` applies with the
  ad-hoc signature (flags `adhoc,runtime`, no `get-task-allow`). Measured on hesperia (macOS 27.0, SIP on) against
  the bundle's own `keeperd`, signed exactly as `keeper` is:
  - `task_for_pid` from a same-uid program is refused (`KERN_FAILURE`).
  - `lldb -p` is refused ("Not allowed to attach to process").
  - `DYLD_INSERT_LIBRARIES` is not loaded.

  The same binary re-signed ad-hoc **without** `--options runtime` still refuses `task_for_pid` to an unentitled
  program. But `lldb` attaches and stops it, and an inserted library runs. A build signed that way (a bare
  `codesign -s -`) gives a same-uid debugger the pair, so keeper's builds keep the runtime flag. What a Developer ID
  would add is not available (owner, 2026-12-20: "i dont have active apple developer program membership"):
  - notarisation and Gatekeeper's trust of a downloaded copy;
  - a designated requirement naming a team (the spike's rejected fallback could not be built anyway);
  - TCC grants that survive a rebuild. An ad-hoc build's designated requirement is its cdhash, so Screen
    Recording and the microphone ask again after each rebuild.

### The browser door (KD/AD-16, story E04 S1)

- **Web door.** The browser pins the origin: a host manifest's `allowed_origins` names only keeper's extension, so
  another extension with `nativeMessaging` cannot start `keeper-web-host` for itself, and the host refuses any other
  `argv[1]` before it dials. Through the door, writes are capped at `propose`, `decide` and `secret` are unknown ids,
  no `a2ui.*` operation is reached, and nothing answers while `wire.web` is off (its default). The keeper extension's own page
  rendering hostile content is contained by Manifest V3's content security policy (`script-src 'self'`, no remote
  code, E04 S2), and the page draws no agent surface at all: what such a page could do is what the door allows,
  never a decision.
- **Native-messaging origin.** `argv[1]` is the browser's word, not a credential: any process running as you can start
  `keeper-web-host` with the pinned origin and speak the Web door. The door's boundary is therefore the same uid, as
  for `keeper-cli` and `keeper-cli mcp`, and it widens nothing such a process could not already reach through the
  socket with `"door":"cli"`.
- **User manifests.** Outside Nix the manifests live in your configuration directory, writable by any process running
  as you; one that rewrites `path` makes the browser start another program for keeper's extension. That program gets
  what the extension sends it, never more of keeper than the socket gives any process running as you. keeper rewrites
  the files each time `wire.web` goes on and removes them when it goes off; the Nix module's are in `/etc` and the
  home-manager module's in the Nix store.

### Not defended

- A program that can drive keeper's window (for example, with Accessibility permission) and press
  approve.
- A relay of the socket over `ssh -L`.
- The rule that the MCP program never applies a change applies only to that program. An agent that
  can also run commands can invoke `keeper-cli` and get whatever this device allows.
- `propose` is a record and a separate step in keeper's window, not a wall.
