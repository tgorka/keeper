# Project decisions

> **Frozen at D-103 (2026-12-25).** Decisions from `D-104` onward live as one file each under
> [`docs/decisions/`](decisions/README.md) (`docs/decisions/D-NNN-<slug>.md`, enforced by
> `bun run check:decisions`). Never append new `## D-` sections to this file; amend an archived
> decision by adding `amends: ["D-42"]` in the new decision file's frontmatter.

Durable, project-level decisions — the ones that shape what keeper will and won't build,
recorded so they stay discoverable instead of living only in planning artifacts. Each entry
cross-references its source (PRD / architecture spine) so a reader can always trace a decision
back to where it was made. Entries are numbered D-1, D-2, … as they are made.

## D-1 — Paid Apple Developer Program: deferred by decision

keeper defers the $99/yr Apple Developer Program. This is a deliberate deferral, not an
oversight and not a purchase — recorded here because the deferral is load-bearing.

- **Unlocks (only the paid program grants these):** APNs push; the Notification Service
  Extension (NSE) for background notification decryption, with its 24 MB memory ceiling and
  App-Group store-layout implications; TestFlight; App Groups; and AltStore PAL notarization for
  EU distribution. (PRD §13.5; architecture spine "Deferred")
- **Opening trigger:** the gate opens only when push becomes a product goal. (PRD §13.5; §13.8,
  the paid-program-timing open question)
- **Constraint it forces:** once push is on the table, keeper's client-only posture makes it a
  PRD-level question — push must ride a homeserver operator's gateway, Beeper's, or a user-run
  Sygnal. It must **never** ride project infrastructure. (NFR-11; PRD §13.5) This is the
  load-bearing reason the gate exists: keeper contacts only user-configured homeservers/bridges,
  Beeper's API when a Beeper account exists, and the signed-update endpoint — running push
  infrastructure would break that invariant.
- **Cheap-now mitigations already paid for:** the single `Platform::data_dir()` root keeps all
  account state under one path, so a future App Group container move (NSE era) is a path change,
  not a data migration. (AD-29; FR-65) *Corrected by Epic 98 (story 98.1):* it is a data
  migration — the bytes move once, and a phone folder's absolute path was stored in `sync.db`
  (Epic 66) — so the move is journaled (`keeper_core::container`) and phone folders are stored
  relative to the data directory; `docs/ios.md`, *Where keeper keeps its data*. Plan B (UniFFI + native SwiftUI shell) stays shelved with
  its revisit triggers recorded — the blank-webview bug class proving unfixable across Tauri
  releases, or NSE work beginning. (PRD §13.8)
- **Status / owner:** deferred. Revisit is owned by the PM/owner, when push demand is real.
  (PRD §13.8, the paid-program-timing open question) Reopened by D-35 (2026-10-02): the paid
  program is assumed, and push rides a gateway the owner runs, never project infrastructure.

## D-2 — Virtual files are pointer files, not filesystem virtualization

> **Amended by D-45 (story 120.4).** For tgdrive and neuradrive, a virtual file is no longer a
> committed LFS pointer: it is a manifest entry whose bytes are in the object store the server names,
> and nothing is at its path on a device where it is not (D-42, story 119.1). The refusals below —
> File Provider, FUSE, `fanotify`, on-read hydration — stand. Folders still synced through git keep
> this entry as written until story 121.4. The entry is kept as written.

keeper will let a clone hold LFS-tracked content as metadata only, materialize it on request and
release it again — but it will **not** make that content appear at its true size in `ls` or in
Finder. This is a closed question on macOS and a deferred one on Linux, and it is recorded here
because the "why not" will otherwise be re-asked every time somebody sees Dropbox do it.

- **What is built:** the virtual state is the committed git-LFS pointer in the worktree,
  byte-for-byte. Metadata (true size, oid, modification time, provenance, where the bytes really
  are) is answered from the index, the pointer, keeper's own ledger and `git log` — never from the
  worktree stat for the size. Hydrate and dehydrate are explicit verbs; release is lazy, budgeted,
  and rides a successful sync. (AD-122…AD-134; Epic 56)
- **When a locally-authored file may be released:** never until keeper has confirmed that exact
  path reached the remote, and then a TTL (24 h by default) after that confirmation — not after
  last use. Content that merely arrived from the remote and was never modified here keys off last
  use instead. Two clocks, because only one of the two cases can lose data, and that case gets the
  stricter one. (AD-131; Epic 56, story 56.5)
- **Automatic release is the default, not the only path:** release is a keeper *task* with three
  modes — off, manual, scheduled — so "a nightly script" is a supported way to run it rather than
  a workaround. (AD-136; Epic 57, story 57.4)
- **Why not macOS File Provider:** `NSFileProviderReplicatedExtension` has exactly the right
  semantics — dataless items, `fetchContents` on read, `evictItem` — but its storage is exposed
  under `~/Library/CloudStorage/<Provider>` and its container path is relative to an app-group
  container. There is no documented API to virtualize a path the *user* chose, which is the only
  path a synced folder ever has. `SF_DATALESS` *"may not be set or unset from user space"*
  (`chflags(2)`), so keeper cannot mark its own files dataless either. Kexts are policy-dead.
  (research §4.1, §11.3; AD-130)
- **Why not FUSE on macOS:** macFUSE's licence forbids redistributing binaries "bundled with
  commercial software … including the automated download or installation", and its kext is
  closed-source; fuse-t is free for personal use only. Both fail the permissive-only cargo-deny
  firewall that D-1's sibling rules already impose. (research §4.1, §11.4)
- **Why not `fanotify` HSM on Linux yet:** it is the only mechanism that can decorate paths in
  place, and it is immature — kernel ≥ 6.14, `CAP_SYS_ADMIN`, `mmap` materializes whole files
  because the page-fault hook was merged and backed out, directory events and filesystem freeze
  deadlock, and every read re-fires the event because the planned BPF suppression is
  unimplemented. (research §4.2, §11.5)
- **Why no on-read hydration at all:** a `grep -r`, Spotlight, a backup agent or a `du` walks the
  tree and hydrates everything. Microsoft documents "large-scale hydration and unexpected data
  consumption"; Nextcloud shipped an infinite implicit-hydration loop; Lustre HSM ships a mode
  that returns `ENODATA` instead of restoring. keeper already chose this side once, for iCloud
  placeholders (`docs/sync.md` §4). (research §8; AD-128)
- **The cost accepted, stated so it is chosen and not discovered:** `ls -l`, `du` and third-party
  applications see ~130 bytes of pointer text for a virtual file. That representation is not a
  shortcut — it is the only one `git status` tolerates, because the pointer *is* the committed
  blob. (research §2.1; AD-124)
- **Revisit triggers:** an Apple API that virtualizes an arbitrary path; or the `fanotify`
  page-fault hook plus BPF event suppression both landing. A read-only Linux FUSE **mirror**
  mount (never a virtualization of the worktree itself) is deferred with its shape already
  recorded. (AD-130)
- **Status / owner:** decided. Owner is the architect; Epic 56 implements the pointer design.

## D-3 — Scheduled work is keeper's own; scheduled *self-update* is not

> **Superseded by D-46 (121.4).**

keeper will hold named tasks with a schedule, a last run and a last result, runnable on the sync
daemon and on the desktop app and drivable from `cron`. It will **not** let a schedule replace or
restart a keeper binary. Recorded here because the two look like one feature and only one of them
is safe.

- **What is built:** a task record, a schedule validated when it is saved, a due-gate on the tick
  each host already runs, a one-shot CLI verb a `cron` entry or systemd timer can call, and a view
  that states which host will actually run each task. (AD-135…AD-137; Epic 57)
- **Why not a second scheduler:** one clock per host process, because two schedulers over one git
  repository produce concurrent index locks — the rule the notes cadence already follows. (AD-62)
- **Why `update` is excluded:** the daemon holds a durable journal and can be mid-push at any
  moment; swapping its binary unattended is how a routine release becomes a corrupted transfer.
  That refusal predates this decision and survives it. (`docs/sync.md` §13; AD-136)
- **The platform asymmetry, stated so it is not discovered:** on Linux the systemd user service is
  a real background host, and a timer/oneshot pair ships beside it calling the same one-shot verb;
  both need `loginctl enable-linger` to survive logout. That condition is checked rather than
  assumed — `systemctl --user is-enabled` means *wanted at login*, not *survives logout*, so the
  Tasks view stats the file `enable-linger` creates and shows a lingering box *"logged in or not"*
  and a non-lingering one *"its schedule stops when your session ends"*. On **macOS keeper ships no
  background host at all** — the `keeper-syncd` binary *is* built and published for macOS, and its
  one-shot verbs work there, but no launchd plist exists anywhere in the tree, so nothing starts
  `watch` and nothing triggers a task. The desktop app is therefore the only host keeper provides,
  a task runs only while keeper is running, and the UI says so rather than implying a schedule that
  cannot fire. (AD-137; `docs/sync.md` §14)
- **Revisit trigger:** a launchd agent for `keeper-syncd` on macOS. The blocker is not the crate —
  it builds and ships there — it is deciding what a background daemon on macOS should own when the
  app is already a real background host. Until then the asymmetry is visible in the product, not
  hidden.
- **Status / owner:** decided. Owner is the architect; Epic 57 implements it. D-33 (2026-10-02)
  lets an *agent* run an argument list inside an OS sandbox behind an approval tier; it adds no
  task kind and no shell string, so this entry's refusals stand.

## D-4 — The endpoint is yours, never keeper's

> **Amended by D-37 (2026-10-20).** The ⌘9 surface below is gone (Story 108.3a). "The endpoint
> is yours" survives in two places: the agents server's address, which keeper ships none of
> (`agents.server_url`, `docs/agents.md` § *The agents server and pairing*), and the model provider
> rows notes search reads (`docs/egress.md` § *A model provider is a destination you typed*). The
> entry is kept as written.

keeper will talk to a model — a Hermes Agent profile, an Ollama model or any OpenAI-compatible
endpoint, over the OpenAI-compatible wire, from a surface of its own at ⌘9 — and it will **not**
decide where that model lives. There is
no default endpoint, no hosted model, no keeper-operated proxy, no telemetry about what you asked,
and no opt-in scaffolding for any of them, because there is nothing to opt into (`docs/egress.md`,
*The no-telemetry invariant*). Recorded here because a chat feature is where every one of those is
first proposed as a convenience, and the refusal has to be findable before the proposal is made.

- **What is built:** a provider is a record you create — a kind (`hermes` | `ollama` |
  `openai`), a base URL, a credential behind the keychain port — and a bot is (provider,
  model-or-profile, identity).
  Because keeper ships no endpoint, the base URL is **required, not defaulted**: a fresh install has
  no provider row, no egress row and no pane content beyond the sentence that says so, and typing
  the URL is the explicit act that creates the destination. Every configured provider then appears
  in Settings → About as a derived, host-only egress entry through the same reduction git remotes
  use, and a loopback or private-network host is accepted and disclosed rather than blocked, since
  that is where Hermes and Ollama live by default. (AD-146…AD-148, extending AD-53; Epic 61,
  stories 61.1, 61.4, 61.13)
- **The third kind, and why it is not a contradiction of the closed set:** AD-146 closed the
  kinds at two and named its own revisit trigger — a third kind with a real endpoint to read
  (DW-214). CLIProxyAPI met it, so `openai` speaks to any OpenAI-compatible endpoint:
  bearer-authenticated, the model in the body, models listed from `/v1/models` with no stated
  capability, keeper running the tools. The endpoint is still yours; there is no default base URL
  for it either, and `omp` stays closed. (AD-369, FR-776, NFR-121; Epic 89, story 89.6)
- **Why no default, no hosted model, no proxy:** each would make keeper a party to the
  conversation. A default endpoint is a destination the user did not choose; a hosted model or a
  keeper-operated relay is project infrastructure on the traffic path, which is the invariant D-1
  already refuses to break for push and this decision refuses to break for chat. The client-only
  posture (NFR-11) is not a posture about Matrix; it is a posture about keeper. (AD-148; PRD §13.5)
- **Why a Hermes bot gets no drive grant:** Hermes executes its own tools on its own host under
  its own permission model — `/v1/capabilities` declares `tool_execution: "server"`, no route lets
  a client register a tool, and an api-server session defaults to `unattended_mode: deny`. A grant
  keeper offered there could never be exercised, and an affordance that cannot act is the lie AD-27
  forbids, so the Hermes pane offers none and says why in one sentence. The drive tools are offered
  only where keeper is the thing that would run them: an Ollama bot whose model advertises `tools`,
  or an `openai` bot, whose endpoint states no capability and so is offered them with the
  unknown-tools warning.
  (AD-151, AD-158, AD-159; Epic 61, coordinator correction to 61.10; research §2.6, §2.13)
- **The honest route to that capability, deferred and not rejected:** keeper *serving* MCP. Hermes
  loads `mcp_servers:` from its own configuration over stdio or HTTP, so keeper could serve the same
  seven verbs, behind the same grant, to a bot running on another host. That inverts the direction
  of the connection — a listening socket is not an outbound request — so it needs its own threat
  model and must not be designed from the client side by analogy. (DW-215; research §2.14)
- **Why voice and the wake word are Epic 62, not a story here:** every credible permissive stack
  needs native dependencies that cannot be compiled or exercised on the development host, and the
  largest open licence question in the research is the one that would ship in the bundle — the
  pretrained keyword-spotting and ASR model weights carry dataset terms the code's Apache-2.0
  licence does not imply. The recording feature's promise that it transcribes nothing is stated in
  six places and enforced by a source scan, and a voice surface that borrowed the recording
  pipeline would make that promise false (superseded by D-29: recording now transcribes on this
  Mac, and still adds no network destination). The direction is recorded so 62 does not
  re-research it.
  (Epic 61, *What stays out*; research §10)
- **Revisit triggers:** a third provider kind with a real endpoint to read against (the enum stays
  closed at two until then, DW-214); the MCP threat model being written (DW-215); the model-weight
  licences resolving and the native voice stack becoming buildable on the development host (Epic
  62). None of them reopens the first paragraph: a default endpoint is not a revisit, it is a
  different product.
- **Status / owner:** decided. Owner is the architect; Epic 61 implements the provider, the surface
  and the grant; Epic 62 owns talk mode. The third provider kind this entry's revisit trigger
  waited for is `openai` (AD-369, Epic 89 story 89.6), an endpoint the person configures; the first paragraph
  stands.

## D-5 — Voice is the system's, on the device, armed by a person

keeper will listen for a phrase and talk to a model on the phone and on the Mac — speech becomes
text on the device, the text is sent to the bot as an ordinary message, and the answer is spoken —
and it will **not** ship a model of its own, send a voice anywhere, or start its own microphone.
Recorded here because each of those three is the first thing proposed when voice is "almost
working", and the epic that built this got one of them wrong in its first draft; the corrected
reasoning has to be findable before it is re-argued.

- **What is built:** a turn is a state machine in `keeper_core::voice` — `Idle → Listening →
  Heard → Sending → Speaking → Idle`, abandonable from every state so the microphone is released,
  with a bounded silence timeout — tested on the dev host against a fake port. Two ports implement
  it in the shell crate and decide nothing: the iOS half over `SFSpeechRecognizer`,
  `AVAudioEngine`, `AVAudioSession` and `AVSpeechSynthesizer` (`crates/keeper/src/voice_ios.rs`),
  and the macOS half over the same recogniser, engine and synthesiser without an audio session
  (`crates/keeper/src/voice_macos.rs`, Epic 63, Story 63.4). Each names its platform through
  `keeper_core::voice::VoicePlatform` (`keeper-core/src/voice/platform.rs:29-32`, `:51`, `:65`),
  so every refusal sentence is composed once and says "this phone" or "this Mac", and the rule
  "may the port record right now" is `keeper_core::voice::may_record`
  (`keeper-core/src/voice/turn.rs:249-252`): false while an utterance speaks on a half-duplex
  platform, which the Mac is. The wake phrase is validated by `keeper-core` (one word is allowed,
  the default is `nixie`, a letter floor refuses something too short to be safe), off until a
  person switches it on, and shown as a live chip whenever it listens. (AD-165…AD-171, AD-175;
  Epic 62, stories 62.4–62.6; Epic 63, stories 63.3–63.4)
- **Why no bundled model weights, ever:** Apple's recogniser and synthesiser are system frameworks,
  so keeper ships no weights at all — and that is the whole reason voice exists on both Apple
  platforms and on neither of the others. Epic 61 deferred voice because every permissive desktop
  stack needs pretrained keyword-spotting and ASR weights whose dataset terms the code's
  Apache-2.0 licence does not imply, and that is still true for Linux and Windows: nothing with
  clear weight provenance exists for desktop wake-word spotting. What Epic 62 recorded as the
  Mac's own open question (DW-219: "macOS's own `SFSpeechRecognizer` is a separate port with its
  own entitlement story") Epic 63 collected: the Mac spots the phrase in the same on-device
  transcript it already produces, so no spotter and no weights are needed there either, and the
  entitlement story is two usage strings in `crates/keeper/Info.plist:22-33`. The port exists and
  passes every test that runs on the dev host; it has not yet been compiled or run on a Mac, and
  that gap is DW-228, worded as a gap. (`objc2-speech` and `objc2-avf-audio`, both `Zlib OR
  Apache-2.0 OR MIT`; D-4, *Why voice and the wake word are Epic 62*; Epic 62, *Why this is
  possible now*; Epic 63, Story 63.4)
- **Why on-device recognition only, with no server fallback:** `docs/egress.md` claims to be the
  record of every network destination keeper contacts, and NFR-11 rests on that claim. Apple's
  recogniser will fall back to Apple's servers unless told not to, and that fallback would be a
  destination the file does not name. So every request sets `requiresOnDeviceRecognition = true`,
  the recogniser's `supportsOnDeviceRecognition` is checked first, and a locale whose model is not
  on the phone gets a sentence naming the language to download — never a quiet round trip. This is
  enforced, not asserted: a source scan over the voice modules of both crates fails the build if a
  request is ever built without the flag, if the flag is ever `false`, or if a network API appears.
  (AD-166; FR-402, NFR-50; `voice_on_device` in `keeper-core`'s tests)
- **Why armed in the foreground, and why keeper never arms itself:** what iOS forbids is
  *starting* the microphone from the background — "apps will not in general be allowed to start
  recording while in the background" is Apple's sentence, not a limitation of this implementation.
  What iOS supports is the other half: a session armed while keeper is in front keeps running with
  another app in front and with the screen locked, under `UIBackgroundModes: audio` and the
  `.playAndRecord` category. So listening is one deliberate act and then hands-free, and four
  things stop it: the person turning it off, iOS ending the audio session (a call, Siri, another
  app taking the microphone — the port re-arms when the interruption ends, and says it stopped when
  it cannot), keeper being force-quit, and a reboot. Waking on the phrase after a force-quit or a
  reboot, or without keeper ever having been opened, is **refused by iOS**, not unbuilt by keeper —
  and the system microphone indicator stays lit for the whole of an armed session, which no app can
  hide. All of that is one `const` in `keeper-core`, rendered beside the switch and nowhere else.
  (AD-168, AD-169; FR-404…FR-406; Apple DTS, `developer.apple.com/forums/thread/120038`; Epic 62,
  *What the phone cannot have*, corrected 2026-09-03)
- **What the Mac does differently, named rather than discovered:** `AVAudioSession` does not exist
  on macOS, so the two things the iOS port leans on — `.playAndRecord` and `duckOthers` — have no
  counterpart. Half-duplex therefore lives in `keeper-core` (`may_record` is false while the Mac
  speaks, and the turn releases the microphone before every utterance) and keeper does not lower
  other audio on the Mac; both are said in Settings → About, in `docs/egress.md` *On this Mac*, and
  nowhere else. Armed listening on the Mac is a foreground app's capture kept alive by an App Nap
  activity assertion held only while a capture is up (`voice_macos.rs:94-98`); a closed lid
  disconnects the microphone physically and no assertion changes that (DW-227). The three ways to
  reach a turn while keeper is not in front are D-6's. (AD-175; Epic 63, Story 63.4)
- **What App Review has to say about any of this: nothing.** The epic's first draft weighed App
  Store Guideline 2.5.4 against background listening and rejected the feature partly on that
  ground. That was wrong: keeper on iPhone is a free-Personal-Team sideload (D-1, `docs/ios.md`),
  never TestFlight or the App Store, so no review guideline governs this build. What governs it is
  what iOS itself permits and refuses, and that is the list above. (Epic 62, *What the phone cannot
  have*)
- **Revisit triggers:** a Live Activity for the listening state, which needs a widget extension
  and its own signing story on a free Personal Team (DW-222); the macOS port's first compile and
  first run on a Mac (DW-228), which may move sentences but not this decision. None of them
  reopens the second paragraph: a server fallback is not a revisit, it is a new row in
  `docs/egress.md` that this decision refuses to write.
- **Status / owner:** decided. Owner is the architect; Epic 62 implements the turn machine, the iOS
  port, the phrase and the surface; Epic 63 implements the platform vocabulary, the macOS port and
  its reach (DW-219 collected). Amended by D-36 (2026-10-02): turn-taking models from the
  account's `_models/`, still on the device, nothing bundled or downloaded.

## D-6 — The Siri button stays Siri's; keeper's reach on the Mac is the hotkey, the tray and a Shortcut

keeper will start a voice turn on the Mac while it is not the frontmost app — from a global
hotkey, from a menu-bar tray item, and from a `keeper://voice/talk` link a Shortcut can open —
and it will **not** put itself on the Touch Bar's Control Strip or replace the Siri button there.
Recorded here because the owner asked for exactly that, the refusal rests on facts about macOS
rather than on effort, and the same request will be made again the next time someone holds a
Touch Bar Mac.

- **What is built:** an OS-global accelerator under `hotkey.voice`, unset by default, registered
  only where `voice_availability` does not answer `unsupported`
  (`crates/keeper/src/hotkey.rs:297-301`; `keeper-core/src/config/keys.rs:457-461`); a tray row
  that shows idle / listening / speaking and starts or stops a turn; a Settings → Bots voice
  section holding the wake switch and phrase; and the deep link, whose grammar and idempotence are
  `keeper-core`'s (`keeper-core/src/voice_reach.rs:4-8`, `:37`, `:83-87`) — one event asks at most
  once however many `keeper://voice/talk` URLs it carries, and the ask is idempotent against an
  open turn. All four are absent, never disabled, where there is no port. (AD-174, AD-179; FR-420,
  FR-421, FR-422; Epic 63, Story 63.5)
- **Why the Control Strip is out of reach:** it is system-supplied and accepts no third-party
  items; Apple's `NSTouchBar` API places items only in the app region, and only while the app is
  frontmost (Apple, *NSTouchBar*, `https://developer.apple.com/documentation/appkit/nstouchbar`;
  Apple HIG, *Touch Bar*, `https://developer.apple.com/design/human-interface-guidelines/touch-bar`;
  Epic 63, research pass on the Touch Bar, 2026-09-03). The apps that do put
  themselves there — Pock, MTMR, BetterTouchTool — reach it through the private `DFRFoundation`
  framework (`DFRElementSetControlStripPresenceForIdentifier`, `NSTouchBarItem.addSystemTrayItem`),
  which needs a non-sandboxed bundle with library validation disabled. Pock's newest release is
  the `0.9.0-22` pre-release of 2021-09-28 and MTMR's is `v0.27.0` of 2020-11-20, and Pock carries
  an open bug "not working on Macos 26.0 (25A354)" filed 2026-07-24
  (`https://github.com/pock/pock/releases`, `https://github.com/Toxblh/MTMR/releases`,
  `https://github.com/pock/pock/issues/655`, all read 2026-09-03). A signed, notarised,
  Apache-2.0 app the owner installs from a release does not ship a private-framework call that
  macOS may refuse next year, and keeper will not weaken its hardened runtime to make one work.
- **Why an `NSTouchBar` item inside keeper's own window is deferred, not built:** it is
  supported, and it is visible only while keeper is frontmost — which is the one case the hotkey
  and the tray already cover, and the one case the owner did not ask about (he wanted voice
  "especially in the background"). A nicety, recorded as DW-225.
- **The supported route to the Touch Bar:** the Touch Bar's own Quick Actions button lists
  Shortcuts the user pins, and a Shortcut that opens `keeper://voice/talk` starts a turn from
  there. That is the Touch Bar reach keeper offers, and Settings names it.
- **Revisit triggers:** Apple documenting a third-party Control Strip API; a Mac that still has a
  Touch Bar shipping with a macOS keeper supports (the last was 2021's, so the trigger shrinks
  yearly). Neither reopens the private-framework route.
- **Status / owner:** decided. Owner is the architect; Epic 63, Story 63.5 implements the reach.

## D-7 — Following another device's conversation is step-level, never token-level

keeper will show a conversation held on the other device growing on this one — the user turn as
it is sent, each tool call as it starts, each assistant message as it lands — and it will **not**
pretend to stream it. Recorded here because the owner asked for the transcript word by word, the
refusal is forced by a mechanism in Hermes rather than chosen, and the one route around it
changes where transcripts live.

- **What is built:** one conversation identity, Hermes's own `session.id`, sent on every turn as
  `X-Hermes-Session-Id` so two devices land in one session instead of minting one each
  (`keeper-core/src/bots/remote.rs:6-12`, `:68`); a session list that reads `GET /api/sessions`
  when `GET /v1/capabilities` says the endpoint has one and `keeper.db` alone when it does not; a
  row read from Hermes labelled as remote, with which device wrote it and when it was last active;
  a dismissal tombstone so a session deleted here is never adopted back (`remote.rs:425-448`);
  and following, which is the history read `GET /api/sessions/{id}/messages` repeated at 2 s, 5 s
  and 15 s as the session quietens, stopped after five cold minutes, and merged under one rule: a
  turn this device sent is shown as this device wrote it, every other turn as the gateway holds
  it (`keeper-core/src/bots/follow.rs:13-39`, `:44-63`). The interface says "following", not
  "streaming", in one sentence (`src/components/bots/bot-conversation.tsx:185-188`). (AD-176,
  AD-177, AD-181; FR-423…FR-426; Epic 63, stories 63.6–63.7)
- **The mechanism that forces step-level:** `GET /v1/runs/{id}/events` is one `asyncio.Queue`
  per run with a destructive read. A second subscriber steals events from the first, and either
  side disconnecting pops the queue out from under the survivor. So keeper **never opens an SSE
  against a run it did not start**, and a test against a fake gateway that would answer the
  route proves the path is never requested
  (`keeper-core/tests/bots_remote_session.rs:1074`,
  `keeper_never_opens_the_run_events_stream_of_a_run_it_did_not_start`; `follow.rs:7-11`; Epic
  63, research pass on Hermes session transports, 2026-09-03). What Hermes does persist is
  step-granular — the user turn at turn start, the assistant's tool-call block before the tools
  run, the final text before the loop exits — and that is what the other device reads.
- **Why the route around it is not taken:** relaying the live transcript into a Matrix room via
  `m.replace` edits would add no host and would still make the homeserver a place transcripts
  persist, which `docs/egress.md` records as an architecture-level change under NFR-11 with its
  arithmetic: Synapse's default `rc_message` of 0.2 events per second with a burst of 10 throttles
  a 1 Hz edit loop after about twelve seconds; an event is capped at 65536 bytes and an edit
  carries the whole new body; `m.relates_to` stays in cleartext in an encrypted room.
  (`docs/egress.md`, *Why the token-by-token mirror is a destination change*; DW-224)
- **Why Hermes is not made the Matrix bot:** it would give both devices the transcript for almost
  no keeper code, and it moves every conversation off the `/v1` API onto Matrix, turns approvals
  into reactions, and puts transcripts on the homeserver. That is a product decision, not a story;
  recorded as DW-226 so it is decided rather than drifted into.
- **Revisit triggers:** Hermes serving a fan-out or replayable event stream per run; the owner
  deciding the Matrix-bot product question. Neither reopens the first paragraph without also
  reopening `docs/egress.md`.
- **Status / owner:** decided. Owner is the architect; Epic 63, stories 63.6–63.7 implement it.

## D-8 — Voice is a runtime answer, not a capability flag

keeper will decide whether every voice surface exists — the wake switch, the tray row, the
hotkey, the Settings section, the About disclosure — from one runtime question,
`voice_availability`, and it will **not** add a `voice` field to `CapabilitiesVm`. Recorded here
because a capability flag is the obvious shape (every other tier-telling surface has one) and it
would be wrong for this one.

- **What is built:** `voice_availability` answers `null` when voice works and otherwise one of
  `notAuthorized`, `noOnDeviceModel`, `noOnDeviceRecognition`, `noMicrophone`, `noRecognizer`,
  `unsupported` with the sentence to show (`src/lib/ipc/gen/VoiceUnavailableVm.ts`). Every surface
  reads that answer from one store — `unsupported` is every build without a port and renders the
  surface away; any other refusal renders the surface with its sentence and remedy; an unanswered
  question renders nothing, so absence is never decided from a question not yet asked
  (`src/hooks/use-voice-facts.ts`, `src/lib/stores/voice.ts:31-34`). `CapabilitiesVm` gained no
  field. (AD-179; Epic 63, Story 63.5)
- **Why not a flag:** a capability is `cfg!`-shaped — it says what the build *can* do and never
  changes while the app runs. Voice on a Mac changes: Dictation is turned on, a language is
  downloaded, a microphone is unplugged, a permission is granted in System Settings. A flag would
  either be true for a Mac that cannot listen right now (a dead control, AD-27) or would have to
  be recomputed on every probe, at which point it is the runtime answer under another name, with
  two callers who can disagree. One probe governs every surface.
- **Revisit triggers:** none foreseen. A third platform with a port reads the same answer.
- **Status / owner:** decided. Owner is the architect; Epic 63, Story 63.5 implements it.

## D-9 — A spoken answer is spoken in a language this device has a voice for, and the model is told which

keeper will read an answer aloud in the voice of the language the answer is written in, when
this device has such a voice, and will ask the model — on a turn that began by voice — to answer
in the language the person is speaking; it will **not** read text in the voice of another
language, bundle a language model to tell which language a text is in, or send the text
anywhere to find out. Recorded here because the first Mac voice read a Polish answer in an
English voice and the owner could not understand it, because the fix rests on a measured fact
about Apple's inventories that is easy to forget, and because the obvious shortcut — "just use
the listening language" — is wrong in a way that only shows up with a bilingual model.

- **The measured fact this rests on:** recognition and synthesis are different inventories.
  On the owner's Mac, `SFSpeechRecognizer.supportedLocales` lists 63 locales, of which **four**
  support on-device recognition, all of them English; `AVSpeechSynthesisVoice.speechVoices`
  lists **180** voices, one of them Polish (`crates/keeper/src/voice_macos.rs:1161-1162`,
  `:1453-1456`; `keeper-core/src/voice/speech.rs:4-9`; Epic 64, *Facts this epic stands on*,
  probed on hesperia 2026-09-04). So the listening language does not bound the speaking
  language: a person listening in English whose bot answers in Polish *can* hear Polish, and
  before this epic nothing chose a voice at all — the utterance was built with no `setVoice:`,
  so the system default spoke.
- **What is built:** two halves. *Before the turn*, a voice-originated request carries one
  system sentence — *"The person asked this aloud and your answer will be read aloud to them.
  Answer in Polish (pl-PL)."* — naming the listening language (`speech.rs:108-117`, prepended
  in `crates/keeper/src/bots_ipc.rs:1148-1168`); a typed turn's body is byte for byte what it
  was (`keeper-core/tests/bots_remote_session.rs:631`). *After the answer*, the port detects the
  text's dominant language on-device with `NLLanguageRecognizer`, constrained to the languages
  this device has voices for plus the listening one (`speech.rs:49-64`; `voice_macos.rs:1493-
  1518`), and `speech::choose_voice` answers which language to speak in (`speech.rs:66-84`): a
  detected language with a voice gets that voice, the listening locale's own where the languages
  agree; an undetermined text gets the listening language's voice; a detected language with no
  voice is `VoiceUnavailable::NoVoice`, which names the language and the platform's voice
  download page and leaves the answer on the screen (`keeper-core/src/voice/mod.rs:127-130`,
  `:165-168`; `keeper-core/src/voice/platform.rs:69`, `:84`). Every utterance is given its voice
  explicitly (`voice_macos.rs:1524-1533`; `voice_ios.rs:1673-1682`) and the chosen language and
  voice name are logged, so "utterance voice pl-PL" can be read from the console. (AD-182,
  AD-183, AD-188; FR-429…FR-432; Epic 64, Story 64.2)
- **Why the decision is the core's and the detector is the port's:** `choose_voice` is a pure
  function over (detected, listening, voices) with a truth table in its tests, and the port only
  enumerates, detects and obeys. That keeps the rule testable on the dev host, where the shell
  crate does not compile, and keeps `keeper-core` free of a platform `cfg`, a model weight or a
  network. (AD-183; `speech.rs:38-44`)
- **Why `NaturalLanguage` and not a Rust crate:** `objc2-natural-language 0.3.2` (`Zlib OR
  Apache-2.0 OR MIT`, `src-tauri/Cargo.toml:380`) binds a system framework that is on-device
  and has no network path, so `docs/egress.md` gains a paragraph and no destination. The Rust
  candidates were rejected on provenance: `whatlang`'s corpus terms are unverified and
  `lingua`'s models derive from a CC BY-NC corpus, which D-5's "no bundled weights" already
  refuses. (AD-188; Epic 64, *Facts this epic stands on*)
- **Why a missing voice is a refusal and not a fallback:** a wrong voice is exactly the failure
  this epic opens with, and AD-27 says absence, never a dead control. The answer stays on the
  screen, which the person can act on, and the sentence names where a voice is downloaded.
- **What is not chosen:** a *named* voice (Samantha, Zosia). The language is chosen and the
  system's default voice for it is used (`voiceWithLanguage:`); picking among a language's
  voices is DW-232.
- **Revisit triggers:** a platform whose synthesiser lists voices by something other than a
  BCP-47 language tag; the owner wanting a specific voice (DW-232). Neither reopens the first
  paragraph.
- **Status / owner:** decided. Owner is the architect; Epic 64, Story 64.2 implements it.

## D-10 — The voice block in the Bots pane is folded by default, and folded it is one line

keeper will show the desktop Bots pane's voice block — switch, phrase, language, the "Listens
in…" sentence, the note, the limits paragraph — folded to a single truthful line by default,
unfolded by one click that is remembered, and it will **not** remove any of those controls from
the pane or from Settings → Bots. Recorded here because the block did not exist on the Mac before
Epic 63 gave it a voice, so the epic that made the Mac talk also took the transcript's space,
and because "everything starts open" is the default someone will propose again.

- **What was measured:** with `dev/measure-bots.ts` on Chrome at 1440×900 over the dev shell,
  whose fixture is the owner's own case (a Polish system language with English-only on-device
  assets, so the refusal is on screen): before, the block was **223 px** and the transcript
  **259 px of the 872 px pane — 29.7 %**; folded, the block is a **39 px** line and the
  transcript **444 px — 50.9 %**. Unfolded by the person the block is 257 px and the transcript
  226 px (25.9 %) — the disclosure row is what the unfold costs, and unfolding is their choice.
  Every number is a `getBoundingClientRect` height (`src/components/bots/bots-pane.tsx:71-79`;
  `dev/measure-bots.ts:31-32`). (Epic 64, Story 64.1, measured on hesperia 2026-09-04)
- **What is built:** the folded line says what matters while a conversation is on screen —
  `Listening for "nixie" · en-US`, or `Listening off`, with the refusal's first clause when the
  port refuses (`src/components/bots/bot-voice-wake.tsx:128-146`, `voiceFoldedLine`). The fold
  is the repo's cookie-persisted fold idiom with its own cookie, `keeper_bots_pane_fold`,
  folded by default (`src/lib/stores/bots-pane-fold.ts:39`, `:63-65`) — not a key in the column
  fold's set, for the reason that file's header gives: the block is a band inside the transcript
  level, not a column. The layout contract test still pins exactly one `flex-1` child in the
  transcript level (`src/components/bots/bots-pane.test.tsx:628-636`, `:740-743`). Settings →
  Bots keeps the unfolded block, so folding removes no path to any
  control. (AD-184; FR-427, FR-428; Epic 64, Story 64.1)
- **Why folded by default:** the surface's one job is the transcript, and a default is a claim
  about what the surface is for. The notes rail's Files section is the precedent for a band
  that starts closed (`bots-pane-fold.ts:15-23`). A person who wants the block open opens it
  once and it stays open.
- **Why measured before and after, with the pane's own rig:** jsdom computes no layout, so a
  fold that "should" free space is unverifiable in the suite; the number is read from a real
  engine at the owner's viewport or it is not claimed. The rig is checked in beside the pane so
  the next band that folds is measured the same way.
- **Revisit triggers:** a second band in the pane folding (the store's `BOTS_PANE_BANDS` is a
  closed set of one); a pane taller than the block makes the fold moot, which no laptop is.
- **Status / owner:** decided. Owner is the architect; Epic 64, Story 64.1 implements it.

## D-11 — Hearing is shown by a floating window that can never become key, and it does not go over a full-screen Space

keeper will show that it hears — the turn's state, a level meter, the words as they arrive — in
a small, prewarmed, undecorated window that floats above other apps on every normal Space,
never becomes key, never activates keeper, and cannot be clicked; and it will **not** make that
window transparent, and will **not** — yet — make it appear over another app's full-screen
Space. Recorded here because the two refusals rest on facts about Tauri and macOS rather than
on taste, and both will be asked for again the first time the pill looks like a rectangle or
fails to show over a full-screen browser.

- **What is built:** a window of about 220×40 pt (AD-185) on the lifecycle `notes_window.rs` established for
  quick-capture — declared in `tauri.conf.json`, created hidden at boot, never destroyed, only
  shown and hidden (`crates/keeper/src/notes_window.rs:5-6`; the quick-capture declaration is
  `crates/keeper/tauri.conf.json:31-44`) — with `always_on_top`, `visible_on_all_workspaces`,
  `focusable(false)`, `focused(false)` and `set_ignore_cursor_events(true)`, so it floats over
  the app the person is talking into and cannot take a click. It exists only on the desktop,
  only when `voice_availability` is a real answer (D-8), and only while the turn is not
  idle-and-unarmed. It draws the state, a level the core's meter computes from the input tap's
  RMS and lets through at most every 40 ms and only on change (Story 64.3, AD-186;
  `keeper-core/src/voice/level.rs:52-59`, `:90`), and the heard words; under `prefers-reduced-motion`
  the meter is a static fill. The window module is Story 64.4's `crates/keeper/src/voice_window.rs`.
  (AD-185, AD-186; FR-436…FR-439, NFR-54; Epic 64, Story 64.4)
- **Why never key, and why click-through rather than merely unfocusable:** tao implements
  `focusable(false)` by overriding `canBecomeKeyWindow`/`canBecomeMainWindow`, which keeps the
  window from becoming key but does not stop a click on it from activating keeper — only
  `NSWindowStyleMaskNonactivatingPanel` does that, and tao's style mask never includes it. A
  click-through window cannot be clicked, so it cannot activate anything. (tao
  `src/platform_impl/macos/window.rs:414-431`, `:686-693`, `:966-969`, read 2026-09-04;
  Apple, `NSWindow.StyleMask.nonactivatingPanel`,
  `https://developer.apple.com/documentation/appkit/nswindow/stylemask-swift.struct/nonactivatingpanel`,
  accessed 2026-09-04)
- **Why not transparent:** `transparent(true)` on macOS requires Tauri's `macos-private-api`
  feature, enabled under `tauri > macOSPrivateApi`, and Tauri's own configuration documentation
  warns that using private APIs on macOS prevents App Store acceptance (tauri-utils
  `crates/tauri-utils/src/config.rs:2039-2042`,
  `https://raw.githubusercontent.com/tauri-apps/tauri/dev/crates/tauri-utils/src/config.rs`,
  accessed 2026-09-04). keeper enables neither — `tauri.conf.json` has no `macOSPrivateApi` and
  no Cargo manifest names the feature — and will not turn on a private-API flag for a rounded
  corner. The pill is opaque.
- **Why not over a full-screen Space, and what it would cost:** a plain `NSWindow` cannot be
  displayed over another app's full-screen window; `always_on_top` is
  `NSFloatingWindowLevel` only and does not set `fullScreenAuxiliary`, and
  `visible_on_all_workspaces` joins normal Spaces only. The route is an `NSPanel` subclass —
  `nonactivatingPanel` + `fullScreenAuxiliary` + `canJoinAllSpaces` + `hidesOnDeactivate = NO`
  (the last because an `NSPanel` hides when its app deactivates by default, which is the
  opposite of what the owner's case needs) — which `tauri-nspanel` provides at the price of a
  git dependency from a single maintainer whose `v2.1` branch turns on `macos-private-api` as a
  hard feature of tauri, whose `Cargo.toml` has no `license` field so keeper's licence firewall
  trips, and whose open defects abort the process on a style-mask call and on close. The owner's
  stated case — Maps, music, a browser in front — is normal Spaces, which the native builder
  covers. Deferred as DW-229 with the numbers. (AD-187; tauri-apps/tauri#11488, closed not
  planned, `https://github.com/tauri-apps/tauri/issues/11488`; Apple, *How Panels Work*,
  `https://developer.apple.com/library/archive/documentation/Cocoa/Conceptual/WinPanel/Concepts/UsingPanels.html`;
  both accessed 2026-09-04)
- **Revisit triggers:** `tauri-nspanel` publishing a licence field and closing its style-mask
  and close aborts (DW-229); Tauri growing a non-activating or full-screen-auxiliary option in
  its own builder, which would make the panel subclass unnecessary; keeper ever enabling
  `macOSPrivateApi` for a reason of its own, which would reopen only the transparency clause.
- **Status / owner:** decided. Owner is the architect; Epic 64, Story 64.4 implements the window,
  Story 64.5 records the limit.

## D-12 — The phone tier is the platform's, not the width's

keeper will render the phone tier — the single-pane stack — on a reduced-capability platform in
every orientation, size its root by the dynamic viewport, and treat a rotation as a resize; and it
will **not** choose the tier from the viewport's width on such a platform, or let the desktop
frame's cookies be written or read there. Recorded here because the width rule was right for
two years of desktop windows and wrong the first time a phone was turned sideways, and because
"just add a height breakpoint" is the fix that will be proposed next.

- **What was measured:** `src/hooks/use-shell-layout.ts` decided the phone tier by
  `(max-width: 767px)` and nothing else. An iPhone 14 Pro Max is 430×932 pt; rotated it is 932
  wide, so the **desktop tier** rendered at 430 pt tall — a rail, "MENU", a Conversation list
  column, the desktop pane's header and voice block, the Talk and Send controls clipped at the
  bottom edge. Reproduced on the simulator, then on the phone rig (`dev/measure-bots.ts --phone`
  and `--phone-landscape`, hesperia's headless Chrome, iPhone 14 Pro Max metrics, 2026-09-05),
  the Bots conversation open: before, 430×932 was the phone tier with the transcript 742 of 932
  px (79.6 %) and 932×430 was the desktop tier with the transcript 48 of 430 px (11.2 %); rotated
  from upright, the open conversation was gone and the transcript 24 px (5.6 %). After: both
  orientations are the phone tier, 79.6 % upright and 240 of 430 px (55.8 %) rotated — a 52 px
  back bar, a 37 px state line, a 102 px composer, the bottom edge at 430, inside the viewport —
  and rotating either way keeps the same conversation level open
  (`src/components/layout/app-shell.tsx:304-322`; `dev/measure-bots.ts:52-59`; Epic 65, *What he
  saw, and what was measured*, 1; commit `26816fb`).
- **What is built:** `useShellLayout` returns `phone: true` on a reduced-capability platform at
  every width, and keeps the width rule — below 768 px — only off such a platform, so the desktop
  dev harness and a narrow Mac window get the stack as they always have
  (`src/hooks/use-shell-layout.ts:18-23`, `:42`, `:84`; tests
  `src/hooks/use-shell-layout.test.ts:82-99` and `src/components/layout/app-shell.test.tsx:185`).
  The root is `h-dvh`, not `h-screen`: on a phone `100vh` is the largest viewport, the one with
  the browser chrome retracted, so a root sized by it ends below the screen; `100dvh` is the
  height the viewport has right now and follows a rotation (`app-shell.tsx:296-302`, `:323`).
  The four cookie hydrations — the sidebar fold, the panel strip, the Files tree, the surface
  columns — never run on the phone tier, because all four are desktop state, and until this
  decision the rotated desktop frame wrote them and the phone tier read them back
  (`app-shell.tsx:138-188`). The platform answer is `useIsReducedCapabilityPlatform`, computed
  from `CapabilitiesVm` — the same capability that gates every other tier-telling surface
  (AD-137). (AD-189, AD-195; FR-441…FR-443; Epic 65, Story 65.1)
- **Why the platform and not a height breakpoint:** a height rule would make the tier flip on
  the keyboard, on the browser chrome, on a split-screen Mac window, and would still let a
  landscape phone write desktop cookies for the few frames before it flipped. The phone is a
  fact about the build, already answered in `CapabilitiesVm` and already the thing that decides
  what the phone tier lacks (AD-31, AD-137); the width was only ever a proxy for it. Before Rust
  has answered `capabilities()` the width decides alone — the honest default, because it is
  what every build rendered until now and it corrects itself the moment the answer lands, where
  the reverse guess would flash the stack over every desktop window
  (`use-shell-layout.ts:25-32`).
- **Why measured in both orientations with the pane's own rig:** the owner's report was a
  rotation, and jsdom computes no layout, so the rig that measured the Mac's fold (D-10) grew a
  phone mode that emulates the device, loads the app with `?platform=phone` so the mock shell
  answers the iPhone's capabilities, measures, rotates the emulated device and measures again
  (`dev/measure-bots.ts:34-50`; AD-195). A number from a real engine in both orientations is the
  acceptance; a screenshot is the picture.
- **What is not decided:** a tablet tier. An iPad rotates too, and at 1024 pt wide the width rule
  would render the desktop frame on a reduced-capability platform that this decision now calls
  the phone tier; whether that is right for an iPad is its own decision, recorded as DW-234
  (Epic 65, *What stays out*).
- **Revisit triggers:** an iPad build (DW-234); a platform that is reduced in capability and
  yet wants columns. Neither reopens the first paragraph for the phone.
- **Status / owner:** decided. Owner is the architect; Epic 65, Story 65.1 implements it.

## D-13 — The switch persists what the person chose, shows what the port did, and keeper re-arms itself

keeper will keep `bots.wake_enabled` as the person's intent, show a refusal at arming time
beside the switch as a refusal with its reason and remedy, and arm the phrase again — without
being asked — when the refusal clears; and it will **not** persist a "no" the person did not
say, or retry a port that still refuses. Recorded here because the first phone build saved
"no" silently and nobody could tell, because the fix needed a core defect found only by the
re-arm test, and because "if it failed, turn the switch off" is the tidy-looking rule that
will be proposed again.

- **What was wrong:** `bot-voice-wake.tsx` wrote `voiceWakeSet(enabled && unavailable === null)`,
  so toggling on while the port refused — a Polish system language with no on-device asset, a
  microphone not yet granted — persisted OFF and rendered the switch off; nothing re-armed when
  the refusal cleared, and a grant given through the switch did not clear the stale sentence.
  The phrase on the owner's phone was never armed (Epic 65, *What he saw, and what was
  measured*, 2; `src/components/bots/bot-voice-wake.tsx:51-60`, which records the old rule).
- **What is built:** the switch writes what the person chose, whatever the port answered
  (`voice_ipc.rs:532-533` persists the phrase and the intent before arming; `bot-voice-wake.tsx:
  221-236`); a refusal is rendered beside the switch — the availability sentence, or the turn's
  own `failed` reason when the probe did not predict it — with the switch on
  (`bot-voice-wake.tsx:350-366`; the refusal is also pushed to the phone's record,
  `voice_ipc.rs:508`). The rule "arm again now?" is one pure function in the core,
  `keeper_core::voice::should_rearm(intent, armed, refusal_cleared)`: never with the intent off,
  never while `Turn::armed` already holds, never while the port still refuses
  (`keeper-core/src/voice/mod.rs:576-589`; `Turn::armed`, `:386-395`). The shell gathers the
  three facts — the registry's `bots.wake_enabled`, the turn, the port's availability — in
  `rearm_locked` (`src-tauri/crates/keeper/src/voice_ipc.rs:586-593`) and runs it on a grant
  (`voice_authorize`), on a language change that makes the locale capable (`voice_locale_set`),
  on keeper coming back in front (`RunEvent::Resumed` on the phone, the main window's focus on
  the desktop — `lib.rs:1372`, `:1539-1540`, through `voice_ipc::voice_rearm`, `voice_ipc.rs:601-611`)
  and on the port's own resume. On the phone's face the setting, the refusal's first clause and
  the live state are one caption above the composer (`src/components/bots/bots-phone-pane.tsx:
  38-44`, `:169-191`; the desktop's equivalent is D-10's folded line). (AD-190, AD-191;
  FR-444…FR-447; Epic 65, Story 65.2)
- **The core defect the frontend fix alone would not have reached:** `Turn::set_wake` from
  `Failed` recorded the phrase and opened nothing — the arm after a refusal left the turn in
  `Failed` with the device released, so every later toggle was inert however the switch was
  drawn. `set_wake` now treats `Failed` as `Idle` with a reason attached: set moves to `Idle`
  and opens the device, clear moves to `Idle` and releases it, and the stale reason goes with
  either (`keeper-core/src/voice/mod.rs:397-421`). The proof is by mutation: reverting that
  line fails `voice_driver_rearms_from_a_refusal_once_it_clears`
  (`keeper-core/tests/voice_turn.rs:1099-1159` — refused arm leaves `Failed` with the intent
  kept and `armed()` false; `should_rearm` says no while refused and yes once cleared; the
  second arm yields `OpenMicrophone`, `Idle`, `armed()` true, and a third foreground changes
  nothing), which the wave A commit `26816fb` records as run. The companion
  `voice_driver_clearing_the_phrase_from_a_refusal_rests_idle` (`:1164`) pins the other half.
- **Why intent and not outcome:** the switch is the one place the person says what they want,
  and a port's refusal is a fact about the device now — a language not yet downloaded, a
  permission not yet given — that the person is about to change. A switch that flips itself off
  turns the person's "yes" into a "no" they have to notice and repeat, after doing the very
  thing keeper asked of them. Absence, never a dead control (AD-27) cuts the same way: a switch
  drawn on while nothing listens must say why beside itself, and it does.
- **Why never re-arm while the port still refuses:** a refusal retried on every foreground
  would be a loop — the port that refused would refuse again — which is the reason the turn's
  own end never re-arms from `Failed` (`mod.rs:308-311`;
  `voice_driver_does_not_rearm_after_failure_because_the_port_would_refuse_again`,
  `voice_turn.rs:507`). The third argument to `should_rearm` is what keeps the two rules from
  contradicting each other.
- **Revisit triggers:** a refusal that clears without any of the four triggers firing (none is
  known: a grant, a language, a foreground and a resume are the four ways a refusal ends);
  a platform where availability cannot be probed cheaply enough to ask on every foreground.
  Neither reopens the first paragraph.
- **Status / owner:** decided. Owner is the architect; Epic 65, Story 65.2 implements it.

## D-14 — The island is Swift, because Swift is the only door; the free team's costs are paid knowingly

keeper will show its name and its ear's state — armed, listening, heard, speaking — in the
Dynamic Island and on the Lock Screen through a Live Activity, built as the first Swift in the
repository: a `@_cdecl` bridge in the app target and a widget-extension target with the four
presentations; and it will **not** push-update it, will **not** take an App Group for it, and
will **not** claim it works on a free Personal Team until the extension has signed, installed
and been photographed on kalypso. Recorded here because "no Swift in this repo" was a real
discipline until now, because the decision rests on a fact about ActivityKit that is easy to
re-litigate, and because each free-team cost will be rediscovered the next time a profile
lapses.

- **What the owner has today, and why it is not enough:** the orange dot. It is the system's
  privacy indicator, driven by microphone use and not by keeper; it says *some* app holds the
  microphone, it never appears on the Lock Screen, Apple names the app only in Control Center,
  and no tap on it opens keeper. Voice Memos gets its name in the island because Apple's app
  ships a Live Activity, not because it records (Apple Support 108331,
  `https://support.apple.com/en-us/108331`; Apple, *View Live Activities in the Dynamic
  Island*; both read 2026-09-05; Epic 65 research, §4; DW-222).
- **The fact the shape rests on:** ActivityKit is Swift-only. `Activity<Attributes>` is a
  generic Swift class whose symbol is Swift-mangled (`s:11ActivityKit0A0C`) and which has no
  `@objc` surface, so there is no Objective-C runtime class for `objc2` to message — compare
  `SFSpeechRecognizer`, `c:objc(cs)SFSpeechRecognizer`, which every voice port reaches that way
  (Apple, `https://developer.apple.com/documentation/activitykit/activity`, read 2026-09-05).
  The Rust-only route does not exist; the choice was Swift or nothing.
- **What is built:** `Sources/keeper/KeeperIsland.swift`, compiled into the app target, exports
  `keeper_island_start` / `_update` / `_end` / `_free` with `@_cdecl`; `crates/keeper/src/
  voice_island.rs` (`#[cfg(target_os = "ios")]`) declares them `extern "C"` and calls them from
  the one hook in `voice_ipc::push`, so the activity is started when the phrase is armed,
  updated on every turn state, ended on disarm, and — because Apple ends every activity at eight
  hours — ended and requested again at 7 h 45 m while still armed
  (`keeper_core::voice::island::RENEW_AFTER`, `keeper-core/src/voice/island.rs:43`); a request
  refused in the background is recorded once as `island:refused` and retried on
  `RunEvent::Resumed`. The decisions — the state word, the renewal, the 30 s a failure card
  lingers (`FAILURE_LINGER`, `:38`) — are the core's, pure and tested on the dev host; the bridge
  is three audited `#[allow(unsafe_code)]` fns over one `extern "C"` block
  (`voice_island.rs:182-187`, `:197-238`; `docs/constraints-and-limitations.md`). The extension's
  deployment target is 16.2, above the app's 16.0, because `ActivityContent` is a 16.2 API; an
  older phone gets a refusal sentence and nothing else changes
  (`gen/apple/project.yml:175`; `KeeperIsland.swift:140-141`). `KeeperIsland/KeeperIslandAttributes.swift` is
  the `ActivityAttributes`, a member of both targets; `KeeperIsland/KeeperIslandLiveActivity.swift`
  holds the `ActivityConfiguration` with the Lock Screen, compact leading/trailing, minimal and
  expanded presentations Apple makes mandatory; the `KeeperIsland` target
  (`com.apple.widgetkit-extension`, `dev.tgorka.keeper.island`) is declared in `project.yml`
  and embedded by `keeper_iOS`; `NSSupportsLiveActivities` is in `project.yml` and restated in
  `Info.ios.plist`. The `extern` block compiles on the Linux host and only the Mac link proves
  it, so the Mac gate is the first compile of every Swift line. (AD-194; FR-453…FR-455, NFR-56;
  Epic 65, Story 65.5; `docs/ios.md`, *Live Activity*)
- **Why the app process updates it, and never a push:** `Activity.request(…, pushType: nil)` is
  accepted and updates from the app need no APNs, no push entitlement and no token (Apple,
  *Displaying live data with Live Activities*, read 2026-09-05). Push would be a new
  destination, which AD-196 and `docs/egress.md` refuse, and the free tier cannot hold the push
  capability anyway (Apple, *Supported capabilities (iOS)*, read 2026-09-05). Recorded as
  DW-235.
- **Why no App Group:** Apple's Live Activity guide never mentions one; data flows through
  ActivityKit, and the shared attributes file is compiled into both targets. An App Group is
  needed only if the extension read the app's files, which an indicator does not — and the
  third-party Tauri guidance that says widgets need a paid team is about App Groups, not
  activities (tauri-plugin-widgets iOS setup, read 2026-09-05; Epic 65 research, §3).
- **The free team's costs, stated so they are chosen:** a second App ID against the free
  tier's budget of roughly ten per seven days; a second automatic profile that lapses with the
  app's every seven days and is re-signed by the same ritual; the four presentations in
  SwiftUI; the eight-hour end; a foreground-only start, which the arm tap satisfies; and the
  residual risk that a Personal-Team automatic profile trips
  `ActivityAuthorizationError.unentitled` — Apple's table says nothing is needed, and the same
  table mis-predicted Data Protection for this team on 2026-09-03 (`docs/ios.md`, *Signing on
  a free Personal Team*). No new environment variable: the `KEEPER_IOS_REGISTER_DEVICE=1`
  build already mints both profiles because the `keeper_iOS` scheme depends on the extension,
  and the install script prints whether the `.appex` and `NSSupportsLiveActivities` are in the
  installed bundle. (`docs/ios.md`, *Live Activity*; Epic 65 research, §3 and *Verdict* (b))
- **The refusal rule:** if the free team refuses to sign the extension, the refusal is measured
  — the exact xcodebuild sentence, the profile it asked for — and the story ends in a DW row
  with that measurement, never in a quietly narrowed feature (AD-194). Until the coordinator's
  install report and the owner's photograph exist, DW-222 stays open and this decision claims
  a design, not a working island.
- **Revisit triggers:** Apple exposing ActivityKit to Objective-C (none announced); a paid team,
  which reopens only the push clause and only under AD-196's egress rule; the free-team
  refusal measuring true, which reopens the whole shape. None reopens the first paragraph's
  "Swift where Swift is the only door".
- **Status / owner:** decided. Owner is the architect; Epic 65, Story 65.5 implements it; the
  hardware proof is Story 65.6's gate.

## D-15 — The folder on the phone is a mirror, the remote is the hub, the phone never merges

> **Amended by D-45 (story 120.4).** For tgdrive and neuradrive the phone holds what story 119.5
> decided (a `keeper-files` drive in the app's container, D-44 "The phone holds keeper-files
> drives"), the hub is the person's keeper-hq, and nothing on a phone speaks git for a drive. D-16
> stays in force for what is still git on a phone (the config repository) until story 121.4 amends
> it. The entry is kept as written.

keeper will give the phone a folder: a profile that is a remote URL plus a credential in
the keychain, cloned by gitoxide into the app container, fully virtual by default, fetched
and fast-forwarded on open, on foreground and on pull-to-refresh; and it will **not** merge
on the phone, will **not** make the Mac serve the phone, and will **not** link a second git
implementation to get there. Recorded here because the phone lived eight epics without the
folder on a belief nobody had measured, because "just merge like the Mac does" is the tidy
rule that will be proposed the first time a divergence sentence is read, and because the
inverted route was deferred once already (DW-220) and would be re-proposed as the obvious
shortcut.

- **What was measured:** `keeper-sync` sat in the desktop-only target table of
  `crates/keeper/Cargo.toml` from Epic 29 on the belief that gitoxide had no place in an
  iOS bundle, and `cargo check -p keeper-sync --target aarch64-apple-ios` passed on
  hesperia in 25 s (2026-09-05, Epic 66, *What was measured*, 3). The crate was never
  excluded because it could not compile — only because nobody had linked it. What the
  phone genuinely cannot do is spawn: iOS denies `posix_spawn` to third-party apps
  (Apple DTS, Developer Forums thread 747499, cited by Epic 66's research pass,
  2026-09-05), and `git/cli.rs` is the one module in the workspace that spawns `git`, for
  exactly the four things gitoxide lacks — push, worktree mutation, sparse-checkout
  patterns, gc (gitoxide issue #306, closed NOT_PLANNED 2026-07-22). Fetch, clone, commit,
  ancestry, the LFS batch client and the pointer model were already in-process.
- **The question:** how does a phone that cannot run `git` carry a folder the Mac syncs
  with `git` — and what happens when the two histories disagree?
- **Options refused, and why:**
  - *The Mac serves the phone* (DW-220's inverted route, Epic 61's DW-215 for Hermes):
    keeper serving files or MCP to something that reaches them inverts the direction of
    every connection this app makes, turns a client-only app into a server with its own
    threat model, needs the Mac awake and reachable, and adds a device-to-device
    destination `docs/egress.md` would have to name. Refused for the reason it was
    deferred; the remote the Mac already pushes to is a hub that exists, is reachable
    from anywhere, and is already disclosed.
  - *A merge on the phone* (`-X theirs` with the conflict copies, as `do_pull` does on the
    Mac, `engine.rs:6171-6190`): the Mac's reconcile is a `git merge` — one of the CLI
    verbs — so it would have to be rewritten over gitoxide's merge machinery, with the
    conflict-copy contract (AD-43) reproduced exactly, and it would run on a battery, off
    the foreground, with no supervisor to retry and no person watching. A merge that can
    write a conflict copy is a decision, and the phone is the wrong device to take it on
    silently. Divergence on a phone is also rare by construction: the phone writes notes
    and captures and pushes each commit at once (D-16), so the ordinary case is a
    fast-forward in both directions.
  - *libgit2* (`git2`), which has push, merge and worktrees: a second git implementation
    beside gitoxide, a C library with its own TLS and ssh stacks to audit for AD-53, a
    second LFS story, and a second place every refusal would have to be worded. gitoxide
    already carries fetch, clone, commit and the filter pipeline keeper forked;
    what it lacked for the phone was one wire protocol, which D-16 writes in nine hundred lines.
  - *Sparse or materialised by default*: sparse-checkout patterns are a CLI verb, and a
    materialising clone would pull every LFS object onto a phone over the air on first
    sync. Fully virtual is the only default that is honest without a filter driver — a
    driver is a process — and it is what Epic 56 built pointers to be (D-2).
- **The decision:** the phone mirrors a profile the Mac already syncs; the remote is the
  hub and the two devices never talk to each other. A profile on the phone is a remote
  URL, a branch, a name and a credential (`sync_set_credential`, the keychain under
  `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, `crates/keeper/src/ipc.rs:841-849`),
  and its folder is `<app data dir>/sync/<profile id>`, assigned by Rust and excluded from
  backup (`crates/keeper/src/sync_ipc.rs:1313-1355`). It is fully virtual by default
  (`SyncProfile::make_fully_virtual`, `keeper-sync/src/profile/mod.rs:1024`, `:1076-1080`;
  applied at `sync_ipc.rs:1284-1288`), and an open materialises through the batch client.
  The engine is gitoxide alone: `GitEngine::HOST` is `Gix` on iOS
  (`keeper-sync/src/git/cli.rs:118-122`), every shim verb refuses before `Command::new` with
  a sentence naming the phone and the in-process route (`cli.rs:157-184`), and
  `git_report` answers `state: ok, engine: gix` so `CapabilitiesVm.sync` is true there
  (`ipc.rs:1704-1713`). The phone syncs on open, on `RunEvent::Resumed` and on
  pull-to-refresh and at no other time (`crates/keeper/src/lib.rs:686-690`, `:1565-1572`;
  `sync.rs:600-654`, NFR-57). The apply step is `Engine::apply_in_process`
  (`engine.rs:6112-6169`): the remote's tip already in our history means nothing to do;
  ours in the remote's means a fast-forward by `git::repo::fast_forward`
  (`git/repo.rs:2448-2482`, worktree then index then reference); neither means the pass
  ends with `phone_divergence_sentence` — *"this phone has N commits the remote does not;
  push them, or reset this copy — nothing is merged on a phone"* (`engine.rs:719-725`) —
  recorded beside the profile and shown as its status. (AD-198, AD-199; FR-460…FR-463,
  NFR-57; Epic 66, Story 66.2; `docs/ios.md`, *The folder on the phone*)
- **The costs, stated so they are chosen:** a divergence needs a person and a Mac — the
  phone names it and can only *reset this copy* (`Engine::phone_reset`: the remote wins
  every path, the phone's revisions are kept beside them as conflict copies and pushed,
  its history under `refs/keeper/reset/<stamp>`), so choosing between the two revisions
  happens on the Mac; a phone's history starts one commit deep at its first fetch
  (`PHONE_FIRST_FETCH_DEPTH`, kalypso 2026-10-18); a worktree lane and a profile with subpaths refuse on the phone
  at their first sync (the `cli.rs` sentences); nothing repacks on the phone, so the Mac
  keeps the folder's objects bounded; a folder converges only while keeper is in front,
  so a note written on the Mac arrives on the phone the next time keeper opens, not
  before; a fully virtual folder means the first open of every large file is a fetch, so
  the phone is a reader of what it has asked for and not an offline copy of everything;
  and an `ssh://` remote is not refused at the sheet yet (DW-241).
- **The evidence:** `a_phone_clones_and_fast_forwards_with_gitoxide` and
  `a_phone_names_a_divergence_and_merges_nothing` (`engine.rs:25697`, `:25773` — two bare
  repositories, a git-driven "Mac" and a Gix engine; the second asserts the sentence, the
  count and an untouched worktree), `a_fully_virtual_profile_keeps_every_path_away_until_opened`
  (`:25841`), the three boundary tests in `cli.rs` that assert every refusal without
  spawning, and on hesperia `cargo check -p keeper --target aarch64-apple-ios` with
  `keeper-sync` and `gix` in the iOS closure and the five desktop plugins absent
  (2026-09-05, Story 66.2's report). The run on kalypso against the owner's real remote is
  Story 66.2's acceptance and is not yet recorded here.
- **Revisit triggers:** gitoxide growing a merge that reproduces AD-43's conflict-copy
  contract, which reopens only the merge clause and only with a person-in-front rule;
  Apple permitting third-party `posix_spawn` (none announced); a second phone-shaped
  device that needs the Mac reachable for something the remote cannot carry, which
  reopens DW-220 rather than this decision. None reopens "the remote is the hub".
- **Status / owner:** decided. Owner is the architect; Epic 66, Story 66.2 implements it.

## D-16 — A push keeper does itself

> **Superseded by D-46 (121.4).**

keeper will push a phone's commits by speaking `git-receive-pack` over smart HTTP itself —
one `GET` for the advertisement, one `POST` with a single ref update and a pack written by
`gix-pack` — and it will **not** force, will **not** talk to the LFS endpoint from that
code, will **not** carry the credential anywhere but a header, and will **not** replace
`git push` on the desktop. Recorded here because "just add a push to gitoxide" and "just
shell out on the phone too" are both dead ends someone will walk into again, and because
the client-side fast-forward guard is a rule that looks removable.

- **The question:** gitoxide has no push and will not grow one (issue #306, closed
  NOT_PLANNED 2026-07-22); the phone may not spawn `git` (D-15). How does a note written
  on the phone reach the remote?
- **Options refused, and why:**
  - *Wait for upstream*: closed as not planned; there is nothing to wait for.
  - *A push through the Mac* (DW-220's inverted route again): the phone would hand its
    commits to a Mac that must be awake and reachable, and the Mac would push them under
    its own credential — a device-to-device destination, a second identity on the
    commit's journey, and every refusal now two hops away from the person who wrote the
    note.
  - *libgit2 for push alone*: a whole second git implementation for one verb (D-15).
  - *A server-side guard only*: `git push` relies on `receive-pack`'s `non-fast-forward`
    and the desktop keeps doing so; but a phone whose history the remote has moved past
    would then upload a whole pack to be told no, over the air, on every sync until a
    person noticed. The guard belongs before the first byte.
  - *Deltas and thin packs*: a smaller pack for a large history, at the price of the
    delta machinery and a negotiation the receiver must support. A note or a captured
    file on a phone is a handful of objects; the trade is wrong for this caller and is
    recorded as left out, not as a defect.
- **The decision:** `keeper_sync::git::push_http::push` (`keeper-sync/src/git/push_http.rs:127`):
  `GET …/info/refs?service=git-receive-pack` (protocol v0, no `Git-Protocol` header),
  the advertisement parsed for the ref's tip and the capability words; a client-side
  fast-forward guard that refuses as `SyncError::Diverged` — naming both ids and which of
  the two shapes it is, a tip never fetched or a rewritten history, because the remedies
  differ — before a pack is built (`:289-328`, AD-50); a pack of every object reachable
  from the local tip and not from the remote's, found the way `pack-objects --revs` finds
  them (`gix-pack`'s `TreeAdditionsComparedToAncestor`, plain base entries, v2, SHA-1
  trailer — `src-tauri/Cargo.toml:285` is the one new workspace edge, the `generate`
  feature gix leaves off); one `POST …/git-receive-pack` whose body is `old new
  refs/heads/<lane>` with `report-status` and `side-band-64k` requested only when
  advertised, then a flush, then the pack; the status table 401 → `Auth`, 403 →
  `Forbidden`, 404 → the two-reasons `Config` sentence, 5xx → `Network` (`:472-490`); the
  side-band demuxed and `report-status` parsed, an `ng` or a fatal becoming *"`<host>`
  refused the push: …"* unless it classifies as a divergence first, and a report naming
  the ref neither `ok` nor `ng` an error rather than a claimed success (`:186-237`). The
  credential is RFC 7617 Basic through `lfs::batch::sensitive_auth` (`:454-461`, AD-53),
  userinfo is stripped from the URL before use (`:434-440`), and every server line passes
  `scrub_userinfo` (`:204-207`, NFR-26). The phone calls it from one seam,
  `Engine::push_after_commit` (`engine.rs:6547-6572`), on the Gix arm of `push_once` only
  (`:6518-6538`) — the desktop's arm still spawns `git push` (`:6539-6541`, AD-41) — and
  behind the same gate the desktop's `do_push` keeps: no push while an LFS upload is
  outstanding (`:6679-6689`), so a pointer never lands ahead of its object, and nothing
  is sent when the remote already holds every commit here (`:6709-6714`). Pointers travel
  in the pack as their pointer text; the module never talks to the LFS endpoint. (AD-202;
  FR-470, FR-471; Epic 66, Story 66.5; `docs/ios.md`, *A push keeper does itself*;
  `docs/egress.md`, *The phone reaches the same remote*)
- **The costs:** bandwidth on a long history (base objects only — no deltas, no thin
  pack); one ref per call and never a deletion; no `push-options`, no atomic multi-ref,
  no signed push; a 401 is `Auth` and not a refresh loop; a redirect that changes host is
  reported under the original host's name; and `Diverged` carries the folder's directory
  name as its label, which on a phone is the container path's last segment rather than
  the profile's name (Story 66.5's report, open question 1).
- **The evidence:** `crates/keeper-sync/tests/push_http.rs` — a loopback HTTP/1.1 listener
  running the real `git receive-pack --stateless-rpc` on Linux, hermetic
  (`GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM`, a fixed identity and clock, after
  the dev box's global `core.hooksPath` silently replaced the fixture's hook on the first
  run): a first push to an empty bare and a second commit read back as `ok refs/heads/lane`
  and visible in `git log`; an up-to-date push making no `POST`; an amended history and an
  unrelated root both refused with the `POST` count unchanged
  (`a_non_fast_forward_is_refused_before_a_pack_is_sent`, `tests/push_http.rs:325`); an
  LFS pointer blob byte-identical via `git cat-file` plus `git fsck --strict`; a
  pre-receive hook whose stderr carried `http://bob:hunter2@…` reaching the caller as
  `http://***@forge.invalid/rules` with none of the secrets; a wrong credential answered
  as `Auth` without the token in the text. Fourteen tests, and the guard proven by
  mutation: with `fast_forward_guard` made non-fatal the refusal test fails on a second
  `POST` and passes again once restored (Story 66.5's report, 2026-09-05). The run on
  kalypso against the owner's real remote — a capture from the phone appearing on the
  remote and on the Mac after its next sync — is Story 66.4/66.5's acceptance and is not
  yet recorded here.
- **Revisit triggers:** gitoxide shipping a push (which reopens only the transport, under
  the same client-side guard); a forge that refuses protocol v0 `receive-pack` (none
  known — `--stateless-rpc` speaks v0 and `receive-pack` has no v2); a phone use that
  writes more than a note or a capture per commit, which reopens the delta clause. None
  reopens "never a force" or "the credential is a header".
- **Status / owner:** decided. Owner is the architect; Epic 66, Story 66.5 implements it;
  the hardware proof is Story 66.6's gate.

## D-17 — The turn is Rust's; the screen watches

keeper will finish a hands-free voice turn — the phrase, the question, the send, the
answer, the speaking, the stop — in the Rust process, with the webview as an observer of
state it already streams and never as a participant; it will say what it heard and
answered on the lock screen through a local notification every build can post; it will
end an answer on a spoken stop word; and it will **not** keep the webview alive to do any
of this, will **not** move the turn into a web worker, and will **not** ask iOS for a
background task. Recorded here because the turn was designed with the screen as a
participant across four epics and nobody noticed — on the Mac the screen is always there
— and because "just keep the page alive" is the tidy fix that will be proposed the next
time a webview is found not running.

- **What was measured:** the turn was Rust's until it had heard, and the webview's after.
  `Turn::perform` treated `Effect::SendText` as a no-op (`voice/mod.rs:561` before
  `a5e3399`); the send was `BotVoiceMic`'s `onHeard` → `botsChatSend`
  (`bot-voice-mic.tsx:135-146`, `bots-phone-pane.tsx:587-594`) and the speak was the
  pane's reaction to the stream's `closed` (`speakIfHeard`, `bot-voice-mic.tsx:116-124`,
  `bots-pane.tsx:181-183`). On the phone that JavaScript ran only while a Bots
  conversation was the pushed level (`phone-shell.tsx:990-1009`, `:229-231`), and WebKit
  keeps the WebContent process runnable only for a visible view, a page that itself
  plays audio, or a page that itself captures (`WebPageProxy.cpp:3823-3893`); keeper's
  audio is native, so the page qualified for none. Speech was fine in the background —
  `.playAndRecord` activated while armed, `duckOthers` while speaking
  (`voice_ios.rs:1368-1385`, `:1119-1134` at the time), Apple's "obeys the same rules as
  other audio" — and had simply never been reached from there. The lock screen had one
  surface the build could not draw (the island, `voice_ipc::push` fanning out to it
  alone, `voice_ipc.rs:330-333` at the time) and one it had never used: a local
  notification, delivered at once from any thread with no entitlement. And barge-in
  threw the word away: `SpeechDetected` carried no text (`voice_ios.rs:1074-1077` at
  the time), so "stop" stopped the answer and then waited for a question (Epic 67, *What
  was measured*, 1–4, 2026-09-05; `agent://TurnFlow`, `agent://IosBgSpeech`).
- **The question:** how does a turn that began with the screen locked *finish* with the
  screen locked — and who is allowed to know where the question goes when nobody is
  looking?
- **Options refused, and why:**
  - *Keep the webview alive* — a page that plays a silent audio element or holds a
    `getUserMedia` capture so WebKit's `WebPageProxy` keeps its process runnable: it
    spends a second audio session and a second microphone claim to keep a renderer
    awake for a hand-off that is two function calls, it is a behaviour Apple ships and
    revises without notice (the three-flag rule is one file of WebKit and has moved
    before), and it would make the phone's own privacy indicators lie about who holds
    the microphone. Refused for the reason the turn was wrong in the first place: it
    keeps the screen a participant.
  - *A web worker*: a worker lives in the same WebContent process the rule suspends;
    it changes nothing about when JavaScript runs.
  - *A background task* (`beginBackgroundTask`, `BGProcessingTask`): thirty seconds or
    the system's discretion, neither of which is "until the answer is spoken", and the
    app already has the background mode that matters (`audio`) — the process was never
    the problem, the webview inside it was.
  - *Guess the target from what is open*: the pane that was open when the phone was
    locked is not a decision a person made about where a question at three in the
    morning goes. Refused; a target is chosen on the screen or inferred by one stated
    rule, or the turn is refused with its remedy (AD-206).
  - *Barge-in on any speech ends the turn*: FR-403's shape — any speech stops the answer
    and asks — is what a person interrupting to say more wants; only the stop word ends
    it (AD-208).
- **The decision:** `voice_ipc::transition` performs `Effect::SendText` itself by
  spawning `bots_ipc::send_spoken` off the voice lock (`crates/keeper/src/voice_ipc.rs:267-293`);
  `send_spoken` resolves the target and the model in core
  (`keeper-core/src/bots/voice_target.rs:77-101`, `:110`, over `bots.voice_target`, the
  pinned bots and the conversation list — chosen bot, else the pinned bot most recently
  talked to, else "Nothing to talk to yet: choose a bot to talk to under Bots.",
  `NO_TARGET_SENTENCE`, `:32`), opens a Rust `Channel` that re-emits the stream as the
  app event `keeper://bots-spoken-stream` and runs the one `open_turn` a typed send runs
  (`bots_ipc.rs:1330-1359`, `:1224`); the driver notes `Sent` and the first token
  (`:1738`, `:1760`), and the stream's close calls `answer_complete` / `answer_stopped` /
  `answer_failed` (`:1919-1925`, `:1942-1944` → `voice_ipc.rs:300`, `:324`, `:312`), which
  drive `AnswerDone` → `Speaking` with `[Speak(text)]` (`turn.rs:238-244`). The webview
  observes through `listenSpokenStream` (`src/lib/ipc/client.ts:7405`,
  `src/hooks/use-spoken-stream.ts:25`) and the snapshots it already had; `speakIfHeard`,
  the `onHeard` hand-off and the `voice_speak` command are gone. On every island-word
  change while `UIApplication.applicationState` is not `Active` — read on the main
  thread, never the JS lifecycle — `voice_notify` posts a local notification under the
  one identifier `keeper.voice`, `.active`, no sound, with `banner::sentence`'s words
  (`crates/keeper/src/voice_notify.rs:116-136`, `:169-171`, `:175-193`;
  `keeper-core/src/voice/banner.rs:50-70`), cleared when the turn ends or keeper comes
  to front (`:196-205`, `:140-142`). `SpeechDetected` carries its transcript; while
  `Speaking`, `Turn::apply` turns one that matches `bots.stop_phrase` — `parse_stop`,
  three letters, "stop" by default — into `StopHeard`, and `(Speaking, StopHeard)` is
  `Idle` with `[StopSpeaking, ReleaseMicrophone]` and the phrase re-armed
  (`voice/mod.rs:462-491`, `turn.rs:212-214`, `phrase.rs:50`, `:112-114`). The session mode
  is `voiceChat` explicitly and every utterance's end opens an 800 ms gate in which
  transcripts are dropped and recorded as `echo_dropped` with their words, before the
  owed `Silence` is reported (`voice_ios.rs:221`, `:855-867`, `:903-908`, `:1139-1143`,
  `:1458-1459`). (AD-205…AD-209; FR-473…FR-482; Epic 67, Stories 67.1–67.3;
  `docs/ios.md`, *A turn that finishes without the screen*; `docs/egress.md`, the
  provider chapter's last paragraph)
- **The costs, stated so they are chosen:** the target must be chosen, or it is the bot
  most recently talked to — never the one on the screen — and with no pinned bot ever
  talked to a hands-free question is refused; a refusal leaves the turn in `Failed` with
  its sentence until keeper is next in front (D-13's re-arm), so on a locked phone a
  no-target refusal ends listening until keeper is opened (DW-244); a button turn no
  longer fills the composer to be checked before it is sent — Story 62.6's hand-off is
  gone on both tiers, `BotComposer.heard` with it, and the status reads "Heard —
  sending it" (`bot-voice-mic.tsx:82`), because Rust cannot tell a button's turn from
  the phrase's once it performs the send and one turn was the ask; a spoken question
  opens or continues a conversation the person may not be looking at; the lock screen
  shows the first 120 characters of what was heard and the first sentence of the answer
  to anyone who can see the phone; "Thinking" and "Answering" flash as title-only
  banners between "Heard" and "Answer"; a `Listening stopped` banner stays until keeper
  is opened; a whole sentence said within 800 ms of an answer's end is dropped with the
  roll (its words in the ring); and the default stop word is "stop" whatever the
  listening locale, which a recogniser writing another script never spells that way
  (DW-245).
- **The evidence:** `keeper-core/tests/voice_spoken_turn.rs` — a fake port and a fake bot
  host, never an `AppHandle` or an event listener: `WakeMatched → Heard` yields exactly
  one `SendText`, one stream on the resolved target and one utterance
  (`a_heard_question_becomes_one_stream_on_the_target_and_its_answer_is_spoken`, `:147`),
  a button turn takes the same path (`:220`), no target refuses with the sentence and
  sends nothing (`:253`), a failed stream ends the turn with its reason (`:297`), a stop
  abandons and re-arms (`:316`); `bots_ipc.rs:2262` reads the target from a real store
  and refuses when there is none; `banner.rs:128-256` — every word's sentence, the
  first-sentence and clipping rules, and in front posts nothing for every word
  (`:240`); `keeper-core/tests/voice_turn.rs:309-378`, `:912` — the stop word mid-`Speaking`
  is `Idle` with the device released and the phrase re-armed, another word is today's
  `Listening`, a Polish stop word matches normalised, "stopped" and "nonstop" do not;
  frontend: `bot-voice-target.test.tsx`, `bots-section.test.tsx` and
  `bots-phone-pane.test.tsx` (the picker on both tiers), `use-spoken-stream.test.ts`,
  `bot-voice-mic.test.tsx` (no `botsChatSend`, no `voiceSpeak`),
  `src/test/voice-capability.test.ts` (the event name spelled the same in Rust and TS,
  `SendText` performed in `voice_ipc` and `Speak` driven from `bots_ipc::close`,
  `voice_speak` gone). On hesperia, 2026-09-05: `cargo check -p keeper --target
  aarch64-apple-ios` and `cargo check -p keeper --all-targets` clean over the final tree
  (Story 67.3's report). The run on kalypso with the screen locked — the phrase, a
  question, the banner, the spoken answer, "stop" mid-answer, and the ring naming
  `wake_matched`, `turn:heard`, `notified heard`, `turn:sending`, `turn:speaking`,
  `spoken`, `notified speaking`, `stop_matched` and any `echo_dropped` with timestamps —
  is Story 67.4's gate (AD-210) and is not yet recorded here; `docs/ios.md`, *What the
  run on kalypso must show*, is the prediction it is checked against, and DW-243 is
  where its reading goes.
- **Revisit triggers:** the island signing on the free team (DW-222), which adds a richer
  surface beside the banner and removes nothing; a locale whose recogniser cannot hear
  the stop word at all, which reopens only the default (DW-245); a measured echo the
  gate does not catch (DW-243), which reopens the mode and the gate, not the ownership.
  None reopens "the turn is Rust's".
- **Status / owner:** decided. Owner is the architect; Epic 67, Stories 67.1–67.3
  implement it; the hardware proof is Story 67.4's gate.

## D-18 — The store is git, and what that costs

> **Superseded by D-45 for the drives (story 120.4).** tgdrive and neuradrive are manifest rows in
> their domain and bytes in its object store; their git repositories are frozen and archived as
> their history, which is not imported. Folders still synced through `keeper-sync` keep this entry
> until story 121.4 removes it. The entry is kept as written.

> **Superseded by D-46 for the repositories not cut over (121.4).**

keeper's folder sync stores the tree in a git repository with git-LFS for content above a
threshold, and it will keep doing so. This is recorded here because it was never a decision
before: `epics.md` enters git as an owner premise ("synchronize a local folder with a server
over the git protocol, built on gitoxide"), and the sync research of 2026-07-25 scoped itself
to *how*, not *whether* — it surveyed Syncthing, Nextcloud, rclone, gut-sync and Dropbox for
file-completeness mechanics and rejected Syncthing's block protocol *given* git. The review of
2026-09-08 (`_bmad-output/planning-artifacts/review-sync-2026-09-08.md`, §7) asked the question
against the owner's real folder — 155 626 entries, ~450 GB, 72 641 LFS pointers, on a USB APFS
volume, with one person and at most three clients on one Forgejo — and this is the answer.

- **What git buys, for this owner:** a browsable folder any `git` can read, history and
  provenance trailers for free, an agent airlock that is a branch, a server that already exists
  (Forgejo), offline-first by construction, and a causality model (the commit DAG) instead of a
  vector clock. Every alternative that was weighed — an object store (rustfs / S3-shaped) as the
  tree, PostgreSQL on the server with SQLite on the client, a Syncthing-like peer protocol — means
  owning a server, a wire protocol, a migration and a conflict model, and loses the checkout.
  (review §7; research §2.1's REJECT of BEP; AD-40…AD-53)
- **What git costs, stated so nobody re-discovers it:** the per-pass cost is a full index ↔
  worktree comparison and the per-commit cost is the whole tree, neither proportional to the
  change; an LFS transfer is one round trip per object; a blob that entered history above the
  threshold stays there (1.96 GB on the reference folder); every clone is full; two clones of one
  remote on one machine cannot reach each other. (`docs/sync.md` §19, §20 items 6, 8, 9, 11)
- **Where the field cost actually was:** not in git. The 1–5 s full-tree walk cadence measured
  on hesperia (1 371 walks in one session, 666 in one hour) was keeper discarding the watcher's
  path list and running an unclaimed walk behind a 1 Hz poll — the class of cost git itself
  removed with fsmonitor, and which keeper removes the same way, one layer down, because
  gitoxide does not consult `UNTR`/`FSMN` and keeper's index write-back drops them. Epic 70 made
  the pass proportional to the change (AD-227, AD-233) and left the store alone.
- **The assumptions this rests on, each falsifiable:** one writer at a time on any path in
  practice, so conflict copies rather than merges are the right shape (AD-43, now actually
  executed — AD-229); the tree is 99.99 % static per pass, so a watcher-scoped walk is the
  common case; the remote is a git host with an LFS batch API (Forgejo); a person, not a fleet,
  is on the other end.
- **Revisit triggers — any one reopens the store question, none reopens it otherwise:** a
  folder past 10⁶ entries; more than three concurrent writers on one remote; a first materialize
  that must finish in minutes rather than hours (the per-object round trip becomes the term);
  a second owner whose folder is not a git host's tenant.
- **Status / owner:** decided. Owner is the architect; Epic 70 implements the cost model the
  decision assumes; NFR-23 (re-authored), NFR-61 and NFR-62 are the bars.

## D-21 — A search index is derived and disposable; the model is still the files

keeper's notes surface gains a per-vault search index — SQLite with FTS5 and f32 vectors, in
`<vault>/.keeper/search.db` — and the in-memory index of the vault stays what it has been since
epic 35: the only model, published over a `watch` channel, cached only advisorily. This is
recorded here because it overturns a written position: AD-57 and `index.rs:1-10` rejected "a
SQLite table beside `sync.db`" as "a cache-invalidation bug forever", and `docs/notes.md`
listed "a full-text search engine" as deliberately out of scope because "the bounded parallel
scan is never stale". Epic 76's triage of the owner's ask — rank by body, mark the words, find
by meaning — found that none of the three can be computed by a bounded scan of ten thousand
files inside the hundred milliseconds a keystroke allows, and this is the answer.

- **What the index buys, for this owner:** a rank (FTS5 `bm25`), a match position (keeper's
  own matcher over the raw text, so `ł` is `l` everywhere), a vector per chunk from the
  provider the owner already runs, and a hybrid of the two with a floor under the semantic
  half — none of which the scan can give and all of which the list needs to say *why* a note
  is in it. (AD-261…AD-266; FR-563…FR-569; research §2, §3, §7, §8)
- **What it costs, stated so nobody re-discovers it:** one more file the reconciler must keep
  consistent with the files; a chunk table that is re-derived for every changed note; a vector
  per chunk that is a provider round trip to re-derive after a model change; and the standing
  rule that anything it says which the files do not is a bug in the reconciler, never a fact.
  (`notes_vault.rs`; NFR-63, NFR-66, NFR-70)
- **Why the staleness argument does not apply:** the index is fed by the same `Touched` and
  `Rescan` deltas as the model, through the same `(size, mtime_ns, ino)` revalidation, so it
  cannot be more stale than the list; it holds nothing a user did, so discarding it loses
  nothing; and a schema or vault mismatch, or a rebuild, deletes it — a mismatch is a rescan,
  never an error, which is AD-57's own rule applied to one more file. (AD-261)
- **What stays where it was:** ⌘⇧F keeps reading the files; a space's `text:` keeps its
  title-then-body read; the sessions surface keeps the shared matcher; `.keeper/` keeps its
  Tier-0 exclusion so the index never reaches a commit. (AD-20, FR-121; DW-261)
- **The assumptions this rests on, each falsifiable:** a personal vault stays under ~10⁵
  chunks, so brute-force cosine is milliseconds (DW-262 names the threshold); the owner's
  provider answers `/v1/embeddings` on a loopback host, so no egress row is added (D-4,
  NFR-67); the reconciler remains the single writer per vault; the chunker's offsets are into
  the editor's body, so a mark and a cursor share one coordinate system.
- **Revisit triggers — any one reopens the store question, none reopens it otherwise:** a
  vault past 10⁵ chunks with NFR-65 failing; a second writer to `search.db`; a provider kind
  whose embeddings route is not OpenAI-shaped; a measured need for stemming (DW-260) that the
  fold cannot meet; the owner asking for the search index to become the model (it must not,
  and this entry says why).
- **Status / owner:** decided. Owner is the architect; Epic 76 implements it; NFR-63…NFR-70
  are the bars, measured on hesperia before any story closes.

## D-22 — A copy stays a job; two named options let it delete and refill, and the default is unchanged

> **Superseded by D-46 (121.4).**

keeper's verified copy (epic 33, AD-C1) was written as a job, never a relationship: it walks
a source once, moves the bytes, reports each file, and changes nothing about either folder
afterwards. Epic 78 amends that sentence in place rather than quietly contradicting it. The
owner asked for a copy that removes what the source no longer has, and for a say over whether
a destination file he deleted comes back; the triage found that the second already depended,
invisibly, on whether a ledger folder was configured.

- **What changes:** `CopyOptions` gains `prune_destination` (default off) and `refresh_missing`
  (default on). Pruning runs after the copy pass over the set of paths the plan walk already
  saw, deletes only what that walk proved absent, and reports each file as `deleted`;
  refilling examines a behind-the-mark source only when its destination file is missing.
  Both are per-task columns, form controls, `task.toml` lines and daemon flags. (AD-282,
  AD-286; FR-604…FR-606)
- **Why the default stays a job:** AD-C1 was written against the tool that deletes the newer
  file on the wrong side — the failure a person meets without having chosen it. A person who
  turned on `prune_destination` on a form that says what it deletes has chosen it, and the
  copy still remembers nothing but its mark: a prune is a job's last step, not a state.
- **What it is not:** a mirror, a two-way sync, or a watch. The source is never written; no
  journal is kept; the sync engine's stability gate is not shared (a five-minute lookback on
  the mark answers the in-flight-write question for one subtraction). (AD-281; What stays out)
- **The fact this makes visible:** with a ledger, a source behind the mark is not examined;
  without one, every pass is full. `refresh_missing` names that so the answer no longer
  depends on a `.keeper/keeper.toml` key nobody could see, and Settings now shows where the
  ledger is. (AD-285)
- **Revisit triggers:** the owner asking for the source side to change (that is sync, and
  this entry says no); a measured pass where the per-file destination stat of
  `refresh_missing` costs more than the hashing (DW-274).
- **Status / owner:** decided. Owner is the architect; Epic 78 implements it; NFR-77 and
  NFR-78 are the bars.

## D-23 — keeper writes one key into a folder file, and a chosen drive is a ledger drive

The folder tier (epic 46, AD-98…AD-101) was built read-only: a synced folder's own
`.keeper/keeper.toml` is overlaid onto the stored profile at read time, the table never
learns what the file said, and the file wins. Nothing in keeper wrote such a file. Epic 74
put the task ledger's flag into that tier on purpose — a run recorded on one machine has
to be readable on the other, so the folder has to be a fact both machines read — and
epic 78 made the *choice* of drive machine-local. Between them, nothing set the flag, and
the owner's chosen drive never held a log.

- **What changes:** choosing a drive in Settings → Tasks writes `[folder.tasks]
  subfolder = "…"` into that drive's `.keeper/keeper.toml` (creating it), and the engine
  resolves an explicitly chosen drive with the default subfolder even when the key is
  missing, so an unwritable file costs a sentence and never a ledger-less run. Tasks
  joins notes, recordings and sessions in the folder form and the Files tree. (AD-297,
  AD-298; FR-646…FR-652; NFR-85, NFR-87)
- **The bounds on the write:** one block, keeper's own spelling, appended or replaced in
  place; every other byte identical; the same value is not rewritten (the file syncs,
  and a no-op rewrite is a commit); a file that does not parse, or spells the key
  another way, is refused with a sentence and left alone; the result is re-parsed before
  the rename. The reader is unchanged, so 0.8.31 reads what this build writes.
- **What it is not:** a general settings writer for folder files, a rewrite of
  hand-written keys, or a change to AD-98's rule that the file wins. The machine-local
  choice stays machine-local; clearing it removes nothing from the file.
- **What it amends:** AD-285's *"an unknown or unflagged choice costs nothing, never a
  run"* now applies to an unknown choice only; an unflagged choice of a drive that exists
  is honoured. Story 78.5's flagged-only picker is superseded by an every-drive picker
  whose choice is what flags.
- **Revisit triggers:** the daemon needing to read folder files (DW-279); a field-level
  TOML edit being required in the field (DW-280); a second key wanting to travel the
  same way (epic 79's spaces-folder setting names this writer; a table with more than
  one field needs field-level editing first).
- **Status / owner:** decided. Owner is the architect; Epic 80 implements it; NFR-85 is
  the bar.

## D-24 — keeper removes a new note nobody wrote in, and it unlinks rather than trashes

NFR-30 is the notes phase's one unacceptable failure: no keeper code path deletes or
overwrites a note body without a recoverable copy, and every delete goes to
`<vault>/.keeper/trash/`. Story 42.4 made the first exception. A recording stub proved byte
for byte to be what keeper composed is unlinked, because "trashing it would leave the
empty note behind under another name, which is precisely the litter dismissing exists to
prevent" (`ipc.rs`, `dismiss_stub`). Epic 81 makes the second, for the same reason and
under the same discipline.

- **What changes:** a note keeper created on this device with no title and no words
  (the pane, the phone, the palette, ⌘⌥N, a space row, the tray, an empty *New note
  from search*) is removed from disk when the last editor holding it lets it go and no
  panel still shows it, if its file is still exactly what creation wrote. A quit or a
  crash is caught at the drive's next registration. (AD-304; FR-665…FR-668; NFR-89)
- **The proof it requires:** a pointer recorded at creation, read back from disk,
  never assembled. At release, the file at the path creation wrote must have the same
  frontmatter block once `updated` is set aside, which proves the id and that no tag,
  pin or property was written. Its body must be the same up to surrounding whitespace.
  The last words the editor held are written in the same command before the check, and a
  per-subscription gate means no save can land after it.
- **Every uncertainty keeps the file:** a read error, a rename, a different block, a
  word, a failed flush, a second editor still open, a panel that still shows the note,
  an orphan close whose note was opened again. Leaving an empty note behind is untidy.
  Deleting a note somebody wrote in is the mistake this rule exists to make impossible.
- **Why unlink and not trash:** a trashed empty note is still an empty note, in a folder
  a person has to empty. The removal is staged and committed like any other, so if the
  cadence already committed the creation, history holds it. Those bytes are keeper's
  own by construction.
- **What it is not:** a general empty-note cleaner. It never touches a note that existed
  before this device created it, a wikilink's *create and link* note (it has a title),
  a capture page (reused, Story 45.14), a journal entry, or anything created with words.
  It is not a trash bypass for any other path.
- **Revisit triggers:** a third unlink exception (then fold the three into one guarded
  helper with one proof contract); any report of a removed note that held words (the
  proof is wrong, so stop removing); a notes quit flush (DW-286), which would change what
  a crash can leave behind.
- **Status / owner:** decided. Owner is the architect. Epic 81 (AD-304, Story 81.3)
  implements it; `unlink_untouched` in `notes_ipc.rs` is its only unlink.

## D-25 — keeper does not administer other people's directories

The owner asked for user management. keeper has no server, and the per-person config
repository it syncs is a git repository that a forge's permissions may leave writable by
everyone in it. Epic 82 decides what keeper does there, and what it refuses to be.

- **What keeper manages:** the signed-in person's own identity (shown, never edited),
  their roles (read from the identity provider, never assigned), their own directory
  `<login>/` in the config repository, and their own devices inside it. It onboards other
  people by showing a setup link as a QR code or a copyable link. Each person then signs
  in as themselves, and keeper creates *their* directory from the template. (AD-312,
  AD-313; FR-689…FR-691; UX-DR116)
- **What it refuses:** writing, staging or pushing any path outside the signed-in
  person's `<login>/`; rewriting a file that exists, their own `user.toml` included;
  loading a directory whose `user.toml` records a different identity; and any surface
  that lists, edits, resets or removes another person's directory or devices. The
  refusal is structural. `is_own_path` guards the planner, the transport refuses `..` and
  absolute paths again, and the planner only ever creates.
- **Why:** people, roles and access belong to the identity provider and the forge,
  which have audit trails, permissions and admins. A keeper that could edit another
  person's settings would be an unaudited admin tool that anyone with repository write
  access could use, from any device, with whatever roles their token happens to carry.
  A forge that lets everyone write everywhere is the operator's choice. keeper must not
  be the tool that makes the choice dangerous.
- **What it is not:** a restriction on the operator. They may edit any directory in
  the forge, seed `_template/`, pre-create `<login>/user.toml` for a person with an
  `identity_field` of their choosing, or remove a leaver. keeper reads whatever it finds
  there, subject to the identity check.
- **Revisit triggers:** an operator for whom the forge's UI is not enough (DW-291);
  a role-gated admin mode, which would need an IdP-decided role, a different write
  guard, and a commit trail naming who changed whose file; a second account per install
  (DW-297), which changes whose directory is "own".
- **Status / owner:** decided. Owner is the architect. Epic 82 implements it:
  `org_account::layout::is_own_path` and `plan`, and `keeper_sync::config_repo`'s path
  refusal.

## D-26 — A synced setting belongs to the device that changed it last

Epic 82 put a person's settings in a git repository as two pin files keeper creates once
and never rewrites. The owner asked for every setting to be in the repository after a
sync, editable in the app and pushed back, and for a new device to start from the
person's others. Epic 84 makes keeper rewrite five files in the person's own directory,
and decides who wins when two devices disagree.

- **What changes:** preferences travel in `<login>/settings.toml` (every device) and
  `<login>/settings.<device>.toml` (this device). Drives, bot providers and Matrix
  accounts travel in `drives.toml`, `bots.toml` and `matrix.toml`, as offers. keeper
  merges each settings file key by key, applies the result into this device's settings
  table (below every layer file, so `keeper.toml` still pins), and pushes. A new device
  seeds its device file from the same-class device whose file changed most recently.
  (AD-320…AD-325; FR-713…FR-722; NFR-97, NFR-98)
- **Who wins:** a device's first sync against an existing file takes the file. After
  that, per key: a key unchanged here takes the repository's value; a key changed only
  here is pushed; a key changed both here and in the repository keeps *this* device's
  value, because the device syncing now is the one whose change reaches the repository
  last. "Last" means last to sync, not last to be edited: a device that was offline for a
  week wins with a week-old edit when it comes back. A value a device cannot apply (a
  drive, a bot or a folder it does not have) is never its change, so it never deletes or
  replaces it.
- **The bounds:** keeper rewrites exactly those five files, directly under the signed-in
  person's own `<login>/`, and never through a link. `user.toml`, `keeper.toml`,
  `keeper.<device>.toml` and `devices/*.toml` stay create-only. No secret travels: a
  drive or a provider records only which credential it uses (`account`, `own` or
  `none`). `sdk_encryption`, `sync.git_path`, every session-state key and every family
  stay on the device. Nothing offered is added by itself.
- **Why this rule:** it needs no clock. Two devices' clocks cannot be trusted to agree,
  and git orders pushes, not edits. Per key rather than per file, because two devices
  changing two different settings between syncs is the common case, and a whole-file
  winner would lose one of them. Per key rather than per field, because only two keys
  hold JSON (DW-300).
- **What it amends:** D-25's refusal to rewrite a file that exists now excepts these
  five files in the person's own directory. Its refusal to write another person's
  directory is unchanged. Epic 82's AD-312 is narrowed the same way (AD-324).
- **What it is not:** a pin. A synced value is a preference the pane can change, and a
  layer file still wins over it. Nor is it a trust boundary: anyone who can push to the
  repository can edit a person's settings, as they already could edit their pins (DW-303).
- **Revisit triggers:** a report of a lost half of a JSON value (DW-300); a repository
  shared beyond people who trust each other (DW-303); a second account per install
  (DW-297), which would need its own answer to whose settings win.
- **Status / owner:** decided. Owner is the architect. Epic 84 implements it:
  `org_account::settings_sync::merge`, `layout::is_rewritable`, and
  `keeper_sync::config_repo`'s `Write.replace`.

## D-27 — A device restores itself once, then speaks for itself

Epic 84 carried a person's preferences between devices and offered their drives, bot
providers and Matrix accounts, but a device itself could not be rebuilt: half of every
drive, every schedule and every grant lived only in local databases, and a reinstall
was a stranger. The owner asked for every setting in the repository, device-linked
ones too, and for the restore to be automatic. Epic 85 decides what a device may take
back from the repository, and when it stops.

- **What changes:** each device keeps `<login>/device.<device>.toml`: its drives'
  whole profiles (minus id and volume binding) with their schedules, its bot providers
  with their bots and grants, its Matrix accounts. The device-linked keys (the
  encryption choice, the git path, listening, the voice language, the notes-list
  choices, and whether each drive and provider uses the account) join
  `settings.<device>.toml`. A reinstall on the same machine, of the same class and
  platform, keeps its name; another machine with the same host name does not.
  (AD-326…AD-332; FR-723…FR-733; NFR-99, NFR-100)
- **Once:** the first successful sync of an install restores what the file lists and
  this device lacks, then sets a marker. After that the device's own state is the
  truth and overwrites its file, so a drive removed here stays removed. What cannot be
  restored yet (a folder on an unmounted volume, and any grant on it) waits in the
  file and is restored when it can be; nothing waiting is dropped.
- **Only its own file:** a device restores from the file that bears its name, and only
  it writes that file. Another device's drives remain offers (D-26's rule is
  unchanged), and a removal on one device never deletes anything on another.
- **What a restore never does:** arm the microphone. Listening travels and is shown,
  and turning it on is the person's tap on this device. No layer file may set it
  either. A restore never signs a Matrix account in by itself: it starts one
  single-sign-on sign-in, which the person completes. No secret travels: a drive's
  remote loses its userinfo, a credential is `account` or `own`, and a keychain value
  is never read on the way to the file.
- **Why once:** a restore that ran at every sync would undo the person's own later
  choices, and two sources of truth for one device would need a merge nobody could
  explain. Once, then the device speaks for itself, is the rule a person can predict.
- **What it amends:** D-26's device-local exceptions shrink (`sdk_encryption` and
  `sync.git_path` now travel in the device settings file, applied only where they can
  be); epic 84's "nothing is added by itself" now excepts a device's own file.
- **Revisit triggers:** a request to restore on demand (DW-310); a device moving to
  another OS (DW-311); a pre-epic-85 device record taken over by another machine with
  the same name (DW-317); two devices on Forgejo's refresh-token invalidation (DW-312).
- **Status / owner:** decided. Owner is the architect. Epic 85 implements it:
  `org_account::device_state`, `layout::free_device_slug`, the shell's restore, and
  the `account.<id>.restored` marker.

## D-28 — Repository tokens come from the forge or the organization's broker; keeper runs no server

> **Superseded by D-46 (121.4).**

> **Amended by D-43 (story 123.4).** "keeper runs no server" now reads "except the local socket of D-43": keeper
> may open one Unix domain socket per data directory, off until a person switches it on. The rest
> of the entry stands, and it is kept as written.

The owner asked for a button that lists a person's repositories on GitHub (with their
organizations) and on Forgejo, and adds them as drives, fetching through the OAuth token
proxy being built in makistack. keeper is a client only, and a list of private
repositories needs a token that can read them. Epic 86 decides where those tokens come
from, and what keeper does and does not run to get them.

- **What changes:** keeper names repository sources: the account's forge, and GitHub,
  through the broker the descriptor names under `[github_broker]` or through a
  device-flow connection with a public OAuth client. It lists each, marks what already
  syncs where, and adds one repository through the existing form or several under a
  base folder. A drive added from a source signs in through it (`account:<id>` on the
  account's forge, `forge:<source-id>` otherwise), and that choice travels with the
  device's settings. A repository keeper cannot push to (read-only, archived, a mirror)
  is added as a download-only drive. (AD-333…AD-338; FR-734…FR-745; NFR-101…NFR-104)
- **The broker is the organization's, and keeper speaks its protocol.** makistack's
  `github-broker` (tgorka/makistack#863) turns the person's ZITADEL sign-in into one-hour
  GitHub App installation tokens under its own policy. keeper calls `/v1/whoami` and
  `/v1/token` and ships no broker code. RFC 8693 was considered and dropped: ZITADEL cannot
  mint upstream tokens, and the one broker that exists speaks another protocol, so a
  second convention would have been one keeper spoke to nobody.
- **The least token for each job:** a listing token reads metadata only; a drive's token
  covers its one repository, with contents write only when one of the person's grants
  allows it, and read otherwise. keeper chooses the grant the broker's own policy would,
  so it never asks for what the policy refuses. Forgejo is listed through
  `/repos/search` under the grant keeper already holds, rather than widening the grant and
  making every person revoke it first.
- **Tokens stay where secrets stay, and with the person who got them:** the keychain for a
  device-flow connection, one item per source and OAuth client; memory for broker tokens
  and the list, kept for the signed-in identity and forgotten at every sign-in, sign-out,
  forget and setup. Nothing about a list is written to disk, and nothing is polled in the
  background.
- **A token goes only to a host the person saw:** its own forge, whose API must sit on the
  forge's own host (`api.github.com` for github.com), or the broker; and the setup sheet
  lists every such host before anything is written. A descriptor cannot name a second
  Forgejo, because keeper would have no token for it. A travelling `forge:<source-id>`
  applies only where this device can get that token.
- **What it amends:** AD-315's credential choice gains `forge:<source-id>` for drives (not
  for bot providers); AD-326's travelling choice carries it, applied only on that source's
  host. D-25 holds: approving keeper for an organization, installing the GitHub App and
  adding someone to the broker's policy are the organization's acts, not keeper's.
- **Revisited by the review wave (epic 86, amendment A4):** the rules above already carry
  it. It closed a path by which a descriptor's `api_base` could receive a person's GitHub
  connection, made caches answer only for the identity that filled them, and turned a
  silently dropped Forgejo entry into a refusal (DW-330).
- **Revisit triggers:** #863 merging with a changed protocol (DW-324); GitHub refusing an
  installation token as the Basic user name (DW-325); the owner registering keeper's
  OAuth App (DW-323); a second broker for Forgejo.
- **Status / owner:** decided. Owner is the architect. Epic 86 implements it:
  `keeper_core::forges`, the descriptor's `[[forges]]` and `[github_broker]`, and the
  shell's `forge_ipc`.

## D-29 — A recording is transcribed on this Mac, and still reaches no new destination

The owner asked keeper to transcribe meetings — a recording after it ends, by default, and any
audio or video file on request — into segmented transcripts with speakers; to recognise people
in later meetings from a voices bank kept in a drive; to let a person correct both the words and
the people; and to do it offline, inside keeper, on the Mac. Until then keeper promised the
opposite: the recording feature "transcribes nothing", a sentence restated in six places and
enforced by a source scan (D-4, *Why voice and the wake word are Epic 62*). On 2026-09-28 the
owner changed that promise ("Obietnica „recording nic nie transkrybuje" - zmien obietnice -
zmiana decyzji"). This entry records the promise that replaces it, so the old one is not
re-argued and the new one is not stretched.

keeper will transcribe on this Mac, and it will **not** send audio, a transcript or a voice
anywhere, run or call a transcription server, offer a NAS or cloud option, or fetch a model from
anyone but the person's own organisation.

- **What changes:** a finished recording whose drive keeps voices is transcribed after it ends,
  while *Transcribe after recording* is on (the default) and the Mac can do it; any audio or
  video file can be transcribed from Files or Settings. A session's transcript is
  `transcript.json` and `transcript.md` in its folder; any other file's is
  `<name.ext>.transcript.json` and `<name.ext>.transcript.md` beside it. Speakers are diarized
  and matched against a voices bank — people, voice clips, and embeddings kept per model — and
  names and jargon against a dictionary, both kept one file per fact in a drive the person marks
  as keeping voices. A person's confirmed correction adds a voice sample to the bank; nothing
  else writes to it. keeper's macOS minimum rises from 11.0 to 14.0, FluidAudio's platform
  floor, below which its statically linked Swift library would stop keeper from launching (the
  app also carries an rpath to the OS's `/usr/lib/swift` for that library's Swift runtime);
  transcription itself needs macOS 15, where FluidAudio's community-1 diarizer no longer crashes
  (upstream #878). (AD-339…AD-350; FR-746…FR-758; NFR-105…NFR-109; Epic 87)
- **What stays true: recording adds no network destination.** The capture sidecar is untouched
  and its network scan stays. The recording frontend's scan keeps every network token and its
  `Upload`, `Share` and `Cloud` words, and loses only `transcri` (AD-350). Transcripts, clips,
  embeddings and terms are files in the drive the person chose, and leave the Mac only as that
  drive's sync already carries its files.
- **Where the models come from:** the account's config repository, under `_models/`, tracked by
  git LFS and fetched by keeper's own LFS client from the host `docs/egress.md` already lists
  for the settings repository. The LFS endpoint is derived from that repository's URL alone; a
  `.lfsconfig` in it is never read, so the credential goes to no host the repository names.
  Each file is checked against its sha256 before use, and the engine loads only a complete set,
  by path, and only when a completion marker written last says the set is the one the
  repository names now. keeper makes no request to Hugging Face. D-5 holds: keeper's bundle
  carries no weights, and the organisation that runs the account chooses to distribute them.
  Without an account there are no models, and Settings says so. (AD-341)
  > **Amended by D-41 (story 121.3).** The models come from the organisation's general domain
  > on its agents server, one published, checksummed version at a time, not the config
  > repository; without a paired agents server there are no models.
- **Why on this Mac, and not a NAS or the cloud:** the owner asked for offline processing and
  refused a NAS option ("nie rob opcji nas skoro mozna miec wszystko lokalnie"). A NAS would make
  keeper depend on a server the person runs, and add a destination; a cloud API would hand
  meeting audio to a third party. keeper stays a client. (research-transcription-2026-09-28.md §3)
- **Why in keeper's process, and not a sidecar:** the owner asked for no sidecar and for
  `fluidaudio-rs`. The published crate cannot return word timings or speaker embeddings, or load
  models from a directory, so keeper vendors a fork at `tools/fluidaudio-rs/` (MIT, attribution
  kept) over FluidAudio 0.17.4. Its FFI stays in that dependency, and keeper's own code stays
  free of `unsafe`. It runs on Apple Silicon with macOS 15 or later, and nowhere else yet.
  (AD-339, AD-349; DW-335, DW-339)
- **What it supersedes:** the sentence in D-4 that the recording feature transcribes nothing
  (`docs/decisions.md:155-159`), and with it `docs/egress.md` § *Screen recording adds no
  egress*, `AGENTS.md:144`'s "or a transcription", the `transcri` token in
  `src/components/recording/zero-egress.test.ts`, and the comment in
  `src/test/bots-surface-stays-out-of-recording.test.ts`. The planning records that restated the
  old promise (the epic 16, 19 and 20 contexts, specs 20.3 and 20.4, epic 61) are records of
  their time and stay as written; this entry is their pointer. The note stub keeper writes for a
  session still carries no transcription (`notes/recording_note.rs`); the transcript is its own
  file.
- **What is deferred, not refused:** Nemotron 3 Diarization (DW-331), vocabulary boosting
  (DW-332), calibrated matching (DW-333), a later pass over sessions the hook missed (DW-334), an
  engine on the phone, Linux or Windows (DW-335), live transcription (DW-336), summaries
  (DW-337), transcripts in search (DW-338), consent and GDPR handling for voice prints, which
  the owner deferred (DW-342), the audio copied twice more on each engine call (DW-343), the
  models' fetch reading the config clone outside the account gate (DW-344), and a Mac on macOS
  11–13 that auto-updates into a bundle it cannot open (DW-345).
- **Revisit triggers:** upstream `fluidaudio-rs` carrying token timings, embeddings and loading
  by path (DW-339); a Nemotron 3 path that keeps the bank in one embedding space (DW-331); a
  platform other than the Mac asking for transcription (DW-335). None of them reopens the second
  paragraph: a transcription server, a NAS option or a cloud fallback is not a revisit, it is a
  new row in `docs/egress.md` that this decision refuses to write.
- **Status / owner:** decided by the owner on 2026-09-28. Owner is the architect. Epic 87
  implements it: `keeper_core::transcription`, keeper-sync's voices role and model hydration, the
  vendored `tools/fluidaudio-rs`, and the shell's `transcribe_macos` and `transcribe_ipc`.

## D-30 — Media in a note is a `keeper-media` fence, and its grammar is a contract

The owner asked for the transcript view — the player and the transcript's lines — inside a
note, in the notes keeper writes after a recording and in any note, configured by references
only ("tylko referencje do wlasciwych plikow"), as a named code block with a TOML- or
JSON-like body or a link to such a file in the drive; with named moments and windows to jump
to; and with a way to copy the block into another note for part of the time (2026-09-29).
keeper's other blocks in a note are Obsidian callouts, by a rule written down in
`docs/notes.md` § *Widgets in a note*. This entry records why this one is a fence, and fixes
the grammar so notes written today still play in every later keeper.

keeper will **not** write a block the person did not ask for into an existing note, rewrite
one by itself, put an absolute path in one, or let anything but Rust read one.

- **What it is:** a CommonMark fenced code block whose info string's first word is
  `keeper-media`, with a TOML body (version 1). Exactly one source: `session` (a recording's
  identity, the one its note's `session:` carries), `transcript` (a transcript file's path),
  one or more `[[part]]` tables (`file`, optional `camera`, `offset`, `system`, `microphone`),
  or `src` (a `.toml` file in the drive holding the same grammar). Optional `title`, `from`
  and `to` (a half-open window, W3C Media Fragments' temporal rules), `picture`, `sound`,
  `version`, and `[[marker]]` tables (`name`, then `at`, or `from` and `to`). Times are W3C
  Normal Play Time strings or seconds, on the meeting's own clock; keeper writes `"hh:mm:ss"`.
  Paths are relative to the drive that holds the note. Any other key is refused with a
  sentence, and a version above 1 is shown as source. (AD-351…AD-353; FR-759…FR-761; Epic 88)
- **Why a fence here and callouts elsewhere:** a callout keeps a block legible in Obsidian when
  its content is prose or links — a query, a list of pinned files — and that is the rule's
  purpose. A meeting's content is configuration: an ordered list of files, offsets, track roles
  and timed markers. In a callout it would still be TOML, behind `> ` on every line, with
  nothing in it a working link. A fence is also the hook Obsidian gives plugins for exactly
  this (`registerMarkdownCodeBlockProcessor`), the form of its own ` ```base ` block and of
  Dataview. The callout rule stands for widgets; this entry scopes it. (AD-351)
- **What stays true: the note is the person's.** Rust resolves every name — a `session` through
  the recordings index, so a retitle does not break it; a path through `keeper_paths::resolve` under
  the drive's root (AD-65). keeper changes a block's bytes only on the person's action — adding,
  renaming or removing a marker, when only that marker's table changes and every comment is
  kept; *Edit block source*; *Remove widget* — and never by itself. Markers live in the note,
  not in the transcript, which a redo deletes. (AD-353, AD-354; NFR-111)
- **What a reader without keeper sees:** Obsidian, GitHub and `cat` show the block as a code
  block. A clip copied with its words carries them as a collapsed `[!transcript]` callout right
  after the fence, a snapshot keeper never refreshes. Every block keeper writes lists the
  optional keys it does not set as comments after its keys, and the sources a block may name
  last, so a person writing one by hand in any editor sees the grammar. The note keeper writes
  after a recording carries such a `session` block and no transcript text, as D-29 requires; it
  replaces the per-file video embeds for new notes. Notes already written keep theirs until
  the person asks keeper to use the media player in them (the notes options menu), and then
  only a stub whose embeds, or whose bare three-line block, are still exactly what keeper wrote
  is rewritten, and every other byte stays. (AD-356, AD-357)
- **Why `keeper-media`:** the owner's own name for it, "bardziej uniwersalnie (autio, video,
  meeting, podcast, video etc)". The block plays a recording, a transcript or any audio or video
  file, so the name says what it holds rather than one occasion for it; the `keeper-` prefix
  keeps it out of a plugin's namespace. It was planned as `keeper-meeting` and no note ever
  carried that name.
- **What it supersedes:** the stub's per-file `![[…]]` video embeds for notes written from Epic
  88 on (`notes/recording_note.rs`), and `docs/recording.md`'s "the session's note stub stays
  as it was". An embedded audio or video file no longer plays in the note at all: it is a chip
  whose *Play in a player* replaces it with a block, so a note has one way to play media, not
  two. It scopes, and does not revoke, `docs/notes.md`'s "callouts, not fenced blocks".
- **What is deferred, not refused:** an Obsidian renderer for the block (DW-347), paths into
  another drive (DW-348), a player that keeps playing when its block scrolls away (DW-349),
  Media Extended's `#t=` links in ordinary embeds (DW-350), a `keeper://` link to a marker
  (DW-351), refreshing a clip's words (DW-352) and meeting-wide markers (DW-353). Corrections
  inside a note (DW-354) arrived with story 88.6: the block is the transcript viewer itself.
- **Revisit triggers:** a grammar change is a new `version`, never a reinterpretation of version
  1; a new source kind or key is added only with a version bump or as an optional key an older
  keeper refuses by name. None reopens the second paragraph.
- **Status / owner:** decided 2026-09-29; the owner is the architect, named the block and asked
  for it to be built. Epic 88 implements it: `keeper_core::notes::media_block` and
  `keeper_core::transcription::media::resolve_block`, the shell's `media_block_ipc` commands and
  the `keeper://transcript-written` event, the note editor's `media-block.ts` and the media
  block panel.

## D-31 — An agent lives in a drive, and its session's log is the truth

> **Superseded by D-37 for conversations (2026-10-20).** An agent's conversation is a row in a
> database keeper-hq serves, not a log in a drive, and the agents keeper-hq runs are defined in
> its image, not in the drives (`docs/agents.md`). The session logs were imported once (Story
> 108.1); the drives keep them untouched, and nothing writes them. The entry is kept as written.

The owner asked for agents with their own sessions, active and archived, that keep "all the data
he needs, scripts he needs to use etc logs but also the message history and actions taken - so the
session can be used after. - also after sync by drive the work can be continued on other device
that will sync the data in sessions (data is all he needs) - but make sure its fast to operate"
(2026-10-01), and for "memory, skills, soul, etc bot data" to "find a right place in the drives"
(2026-10-02). Until now a conversation with a model was rows in a per-device `keeper.db` that
never syncs (AD-154), and a turn kept only its text, not its tool calls. This entry records where
an agent and its work live, and who may write them.

keeper will keep an agent — its soul, its memory, its skills and its sessions — as files in the
person's drives, and it will **not** keep an agent's work in a per-device database, let two hosts
write one session, let a phone or a tablet write a session's log, or let an agent rewrite its own
soul, tools or core memory.

- **What changes:** a drive flagged `[folder.agents]` keeps its agents under `80-agents/`, with a
  `_drive.toml` naming the drive, its principal, its owner and its readers by Matrix id. An agent
  is a folder: `agent.toml` (machine configuration, validated key by key), `SOUL.md` (its
  character, BMAD's persona fields, written by people only), `USER.md` and `MEMORY.md` (core
  memory capped at 1375 and 2200 characters), a per-host journal and immutable proposals. A
  session is the existing flat session in the same drive's sessions zone plus `agent.toml`, an
  append-only log and its approvals. The log is JSONL in dated, per-host, numbered chunks that
  never reach the LFS threshold, with large bodies as immutable blobs; anything the model saw is
  in it, so any host with the folder continues the session. Only the host holding the session's
  Matrix claim writes it, and every line names the epoch and the claim event it was written under,
  so two hosts that both believed they held one epoch mark the session conflicted rather than
  merge. Before a line is written, secret-shaped text in it is replaced by a marker naming its hash.
  A rebuildable `.keeper/` index answers the board, and a served session's in-memory context the
  next turn, without re-reading logs. (AD-360…AD-366, AD-378; FR-769…FR-775, FR-782, FR-783;
  NFR-116, NFR-117, NFR-118, NFR-120; Epics 89, 90)
- **Why files, and why the drive:** a session that is a folder needs nothing but the folder —
  the owner's "data is all he needs" — and it carries git's history, the drive's sync, and a format
  a person can open without keeper. Sessions already live in the drives as files ("files are the
  truth", AD-110); agents join them rather than add a second store.
- **Why a log of chunks with one writer, not markdown edited through the drive tools:** the drive
  tools cannot append and rewrite a whole file per write, and two hosts editing one file leave
  conflict copies. One writer per file, rotated before the LFS threshold, with a torn tail cut on
  open, is the only shape that syncs at file granularity, never conflicts and never turns an
  append into an LFS upload (ruling R3).
- **What it costs, stated so it is chosen:** a session folder holds what its agent read and said,
  so it is as sensitive as the drives it reads: it syncs to every device that syncs the drive, and
  git keeps every committed version. keeper replaces secret-shaped text before a line is written —
  a closed, tested set of token and key patterns — but text of any other shape stays as written
  (DW-430). What a person would not put in a drive, they should not let an agent read into a
  session of that drive (ruling R28 S-17).
- **Why "agent" and not "bot":** `bots` already means keeper's provider models (`keeper-core`'s
  `bots`, the device file's `[[provider.bot]]`). An agent *runs on* a bot; the zone, the flag, the
  crates and the UI say *agent* (ruling R1). The owner's named personalities override the
  brainstorm's "instruments, never characters" for character only; an agent is still drawn with
  keeper's identity marks, never a face.
- **What stays true:** ⌘9 conversations keep `keeper.db` as their truth (AD-154 is unchanged for
  them). The notes are the person's: an agent writes its journal and proposals; core memory
  changes only through consolidation or a person (D-34 governs who may read what).
- **What it amends:** AD-154, for agent sessions only.
- **What is deferred, not refused:** Naia (DW-355); run state kept outside the card file if
  people and hosts collide on cards (DW-374); encrypted state events (DW-364).
- **Revisit triggers:** story 89.5's measured repository growth for a 10 000-line session — its
  `#[ignore]` test, run again — showing the chunk bound is wrong; card conflict copies measured in
  use (DW-374); a secret of a shape the pattern set misses found in a session log (DW-430). None of
  them reopens the second paragraph: a second writer on a session is not a revisit, it is the
  failure this entry exists to prevent.
- **Status / owner:** decided by the owner on 2026-10-01 and 2026-10-02 (rounds 1–3), pinned by
  the coordinator (P1–P3, P6, rulings R1–R4, R19, R27; R28 S-05, S-17; R29 F2, F23; the rulings are
  committed at `_bmad-output/planning-artifacts/agents-coordinator-decisions-2026-10-02.md`, which
  D-32…D-36 cite too). Owner is the architect. Epics 89 and 90 implement it: `keeper_core::agents`
  with the session log's file-level writer, `keeper-ported`, `keeper-agent`'s session runtime, which
  wraps that writer, and the agents folder flag in `keeper-sync`.

## D-32 — Matrix is the agents' only live channel; keeper runs no hub and opens no listening socket

> **Amended by D-43 (story 123.4).** "will **not** … open a listening socket, serve MCP" now reads "except the local socket of D-43": keeper
> may open one Unix domain socket per data directory, off until a person switches it on. The rest
> of the entry stands, and it is kept as written.

> **Superseded by D-37 for agents (2026-10-20).** Agents talk through keeper-hq's databases, not
> Matrix, and keeper no longer carries the agents' Matrix client (Story 108.2). Matrix stays the
> messenger's and its bridges'. keeper still runs no hub and opens no listening socket. The entry is
> kept as written.

The owner wants the agents on the Mac, the iPhone and the Linux server ("I dont want sidecar. I
want my mac, iphone, sever on linux to use it", 2026-10-01), talking to each other "instead of
sub-agents … one point of true", and fast (2026-10-01). The research recommended Matrix for
durable traffic plus a hub of keeper's own for token streaming, tool calls on the device and live
audio (research §6.6). The coordinator reversed that (P4): the owner chose the private voice
option, which sends only text, and a hub would be the first listening socket keeper ships. This
entry records the wire, so the hub is not re-proposed as a convenience.

keeper's agents will talk, stream, ask, decide and hand work to each other only through Matrix
events on the person's own homeserver, and keeper will **not** run a hub, open a listening socket,
serve MCP, or carry agent traffic over any channel the homeserver does not carry.

- **What changes:** one Matrix room per session; a person's DM with their proxy agent is its main
  session, and the person may post there and in the other sessions they start with it; one control
  room per principal. Custom events `dev.keeper.agent.*` carry status, scope, surface requests and
  results, approval requests, decisions and consumptions, doorbells and delegations; state events
  carry claims, host manifests and presence, and never content or a provider's address (state is
  not encrypted). An answer streams as one message edited no more often than every 400 ms —
  coalesced, waiting when the homeserver asks, and closed by one final edit that is always
  delivered; a final answer over 60 KiB is sent as its first 60 KiB plus a link to
  `artifacts/answer-<ulid>.md`, with the full text in the log and that artifact (rulings R18, R23).
  Each agent is a Matrix user and each of its hosts one device of it. The agents'
  client is a lean module in `keeper-core` on matrix-sdk 0.18, beside the messenger. A doorbell
  event makes a host fetch one drive at once. (AD-370…AD-374, AD-378, AD-388; FR-780…FR-784,
  FR-793; NFR-112, NFR-113, NFR-122; Epics 90, 91, 92)
- **Why no hub:** Matrix already gives addressed, queued, end-to-end-encrypted, pushable delivery
  and multi-person membership; a hub would rebuild each of them and add the first port keeper
  listens on, whose threat model (DW-215) is unwritten. With voice on the device, no media plane is
  needed.
- **What it costs, stated so it is chosen:** a streamed edit is a durable event; Synapse's default
  rate limit would throttle it (tuwunel limits only logins), and no one has published Matrix
  delivery latency for a self-hosted homeserver — so NFR-112 measures it and the number is
  published, not assumed. In an encrypted room the server cannot tell an approval from a status,
  so phones decide what to show after decrypting (D-35).
- **What stays true:** D-4 — the homeserver is the person's, and keeper adds no infrastructure
  of its own. D-1's constraint — push rides a gateway the owner runs (D-35).
- **What is deferred, not refused:** MSC4471 event streams (DW-361); addressed to-device
  wake-ups (DW-362); matrix-sdk 0.19 (DW-363); encrypted state events (DW-364); voice on a
  server (DW-402). keeper serving MCP stays where D-4 left it (DW-215).
- **Revisit triggers:** measured p95 Matrix delivery above 1 s on tuwunel; a decision to run voice
  on a server. Either opens a new decision with its own threat model; neither turns a listening
  socket into a default.
- **Status / owner:** decided by the coordinator on 2026-10-02 from the owner's rounds (P4, P5,
  rulings R6, R11, R18, R23, R25; R28 S-01, S-33; R29 F1, F5). Owner is the architect. Epics 90–92 implement it: `keeper_core::agents::matrix`,
  `keeper-agent`'s Matrix sink and approver, `keeper-agentd`, and `Engine::pull_now`.

## D-33 — An agent may run a command only inside an OS sandbox, behind an approval tier

The owner asked for agents with different tools — "access to local drive or notes or use the
keeper itself or the whole computer" — including "heavy bots (like language server, debugger tools
for coding)", and for "connectors for dangerous actions before proceed (to review data in sessions
to proceed after programaticly) - style like in Violoop" (2026-10-01). keeper has refused to run
commands where D-3 is applied: a task kind names a verb keeper owns, never a shell string
(`keeper-sync/src/tasks.rs:151-167`); ⌘9 bots have no shell tool (DW-213); and the scheduled-tasks
architecture said arbitrary commands need "its own decision. Revisit only with a stated threat
model" (`ARCHITECTURE-SCHEDULED-TASKS.md:366-369`). This entry is that decision, for agents only.

keeper will let an agent run an argument list inside an operating-system sandbox, with its
session's workspace writable, the drives readable only while the network is closed, and the
network opened only by a person, for one run, with nothing but the workspace in reach — at the
approval tier the command calls for — and it will **not** run a shell string, run anything outside
a sandbox, add an exec kind to scheduled tasks, give ⌘9 bots a shell tool, or let an approval for
an irreversible action stand for more than once.

- **What changes:** a `run(argv)` tool, sandboxed on Linux by landlock and a seccomp filter
  together and on the Mac by `sandbox-exec`, with a scratch home of its own and no way to read the
  parent's environment or memory; a pure tier rule from T0 (observe) to T5 (forbidden, handed to
  the person), one tier stricter when work is delegated, unattended, tainted by outside content or
  sent through a KVM; a pending action as an immutable record in the session, bound by a digest to
  the exact argv, directory, environment, executable and the files the command depends on; a run
  that parks without holding anything and resumes on whichever host owns the session, consuming its
  approval exactly once — announced on the homeserver before anything runs — and only if nothing it
  relied on changed; a decision that counts only from a verified device of a person allowed to read
  the session. (AD-392…AD-395, AD-405; FR-796…FR-799, FR-809; NFR-117; Epics 93, 96)
- **The threat model the earlier deferral asked for:** what runs is an argv, never a shell; the
  sandbox grants the session's `workspace/` and denies the person's home, the drives' `.git`,
  `/proc` and everything else; no credential is passed, and the binaries' own configuration — the
  workspace's dotfiles, a repository's hooks — is code the session holds, approved at T4; output
  and time are bounded. A command that can reach the internet is a send to anyone, so it is a T3
  approval per run: that approval configures its one destination, as a `docs/egress.md` row says,
  and releases the workspace exactly as the person saw it — with the network open the sandbox
  mounts no drive, so nothing the argv does not show can leave (rulings R24(15), R28 S-03). A
  session tainted by outside content needs a person for anything consequential (D-34). The approval
  binds what was shown to what runs; drift denies it.
- **The Linux filter, exactly (Q7; rulings R147, R213):** the trampoline refuses to start when any
  descriptor but standard input, output and error is open; landlock (ABI 6 or newer, a hard
  requirement) grants only the plan's folders, nothing of `/proc`, `/sys`, `/dev` (but `null`,
  `zero`, `urandom`), `/run`, a drive's `.git/` or `.keeper/`, the home's credentials or the host's
  secrets, and scopes abstract Unix sockets and signals to the run; seccomp answers `EPERM` to
  `socket(2)` for every family without network and for every family but IPv4 and IPv6 with it, and
  in every run to the calls that reach another process (`ptrace`, `process_vm_*`, `kcmp`,
  `pidfd_getfd`, `perf_event_open`, io_uring), the keyrings, System V IPC and POSIX message queues,
  `bpf`, `personality`, a namespace (`unshare`, `setns`, a `clone` with a `CLONE_NEW*` flag),
  leaving the process group (`setsid`, `setpgid`) and every metadata change (the chmod, chown,
  xattr and utime families, which landlock does not mediate), with the x32 numbers too; `clone3`
  gets `ENOSYS` so the C library falls back to `clone`, and a call of another architecture kills
  the process. Each rule is proved twice: on the generated filter itself, and on the kernel beside
  a control outside the sandbox that this host does not refuse. The metadata rule costs modes and
  times inside the workspace too (DW-758).
- **Why a sandbox and not a policy:** in-process guardrails do not hold against an adversarial
  model — "the only security boundary against an adversarial LLM is the operating system" (the
  operator's own lesson, research §3.9). A rule the model can talk past is not a boundary.
- **Why approvals are files:** an approval that lives in memory dies with the process, and the
  person decides from whichever device is in their hand. Violoop's split — prepare, then commit —
  is the record, the park and the consume.
- **What it costs, stated so it is chosen:** on the Mac, the app that hosts a run and the app a
  person approves from are one process, so the identity keeper checks is held by the process that
  asks. keeper therefore takes an irreversible (T4) decision only from another device — the phone,
  or another of the person's keepers — and only from the person who asked; a notification never
  approves it (rulings R28 S-10, S-22, S-28). Two things remain: a person with no other device
  cannot decide a T4 action on a run the Mac hosts, which waits until they can or expires denied;
  and a T2 or T3 decision may still be made on the Mac that hosts the run, so a compromised keeper
  there could approve its own request, visible only on the person's other devices.
- **What it amends:** D-3's application to agents, for agents only — the no-exec stance in
  `TaskKind` and the scheduled-tasks deferral. DW-213's letter is kept (ruling R15): no tool executes
  a shell string, `run` is never a `TaskKind`, and Epic 60 stays reserved and untaken. D-3's refusal
  of scheduled self-update is untouched; ⌘9 bots stay without a shell.
- **What is deferred, not refused:** another device for T2 and T3 decisions on a run the Mac hosts
  (DW-418); a per-host network allow-list for `run` (DW-398); a Linux CI job for the sandbox tests
  (DW-395); a macOS guest VM for risky GUI work (DW-394); computer use on a Linux desktop (DW-393).
- **Revisit triggers:** Apple removing or breaking `sandbox-exec` (its status is unverified); a
  restriction the threat model relies on that landlock and seccomp together cannot express — the
  earlier trigger, landlock covering only TCP, is met and answered by seccomp (ruling R24(5)). None
  reopens the second paragraph: a shell string, or a command scheduled as a task kind, is not a
  revisit.
- **Status / owner:** decided by the owner on 2026-10-01 (round 1), pinned by the coordinator
  (P9, program map 96.1, rulings R15, R22, R24(5), R24(15), R25; R28 S-01, S-03, S-07, S-08, S-10,
  S-22, S-28; R29 F9). Owner is the architect. Epics 93 and 96 implement it:
  `keeper_core::agents::tier`, the approval record, `keeper-agent`'s park and resume, and the `run`
  tool.

## D-34 — A person's data never reaches an agent, a room or a model whose audience is wider than the people allowed to read it

The owner asked for agents some of which are shared — "marta, tgorka - neruadrive" — and some
private — "only for tgorka (nixi) or marta (dixi)" — and said: "i own the server infrastructure and
tgrive is only for tgorka - make sure the sensitive part goes only to the private bots/drives (nixi
needs to be told to use what drive context - but can multiple)" (2026-10-01). One server will host
agents for several people. This entry records how keeper keeps their data apart.

keeper will run each principal's agents in that principal's own process, give a tool nothing
without a grant, and label every byte an agent reads with the people allowed to read it, and it
will **not** let content from a drive reach a room, a drive, a memory, an MCP server, a KVM or a
command whose audience is wider than that drive's readers, unless the person it belongs to allows
that one flow, nor send content from a local-only drive to a model that is not local.

- **What changes:** one `keeper-agentd` per principal under its own OS user (`agentd-tgorka`,
  `agentd-marta`, `agentd-neuraffica`); a process mounts a drive only if every reader of its home
  drives may read it, so the shared principal's process never mounts tgdrive; the readers a host
  trusts are pinned in its own configuration from the forge's collaborators, never taken from a file
  in the drive that any reader can edit; the Mac app hosts only its own person's agents. A label is
  (readers, integrity, local-only): readers intersect, integrity (owner ⊐ peer ⊐ agent ⊐ untrusted)
  takes the minimum, local-only sticks; a session's label is the join of everything it read and is
  shown as a chip — only a person's DM with their proxy resets its integrity at each message the
  person sends. What lands in a drive's inbox, messages or recordings, or cites the web, is outside
  content whoever committed it. Every send, invite, status or scope update, delegation, drive write,
  memory change, MCP call, KVM action and networked command is checked against its sink's audience,
  and every model call against local-only; a block is lifted only by the owning person, through
  their proxy, for one flow, recorded. A consequential action decided on outside content needs a
  person, and a recipient or path taken from outside content is refused. Sensitive agents pin a
  local model. (AD-377, AD-390, AD-391, AD-416; FR-773, FR-779, FR-795, FR-822; NFR-115; Epics 89,
  90, 92, 99)
- **Why three layers:** a label is enforced inside a process and is only as strong as the process.
  OpenClaw is "**not** a hostile multi-tenant security boundary" and Hermes' profiles "do **not**
  sandbox the agent" (research §9.6); the operator has already seen a shared surface leak across
  people. So the wall between people is the operating system, the grant is the wall between a tool
  and a drive, and the label is the check on each send inside one person's process.
- **Why a model provider is a processor, not an audience:** the person chose the bot an agent runs
  on, at an endpoint that is theirs (D-4), so that the agent can read their drives and answer; the
  provider shows nothing to anyone. Treating it as an audience would need a readers list for every
  provider that no one could check, and would forbid an agent to read the drives it exists to work
  on. So a model call is a sink of its own with one rule: once a session has read anything from a
  local-only drive or agent home, every model call it makes — a turn, an embedding, a review
  layer's helper — goes to a local model or is refused. Which cloud provider may see which drive is
  the person's choice when they pick the bot; local-only is how they refuse it (ruling R28 S-04).
- **What it costs, stated so it is chosen:** a proxy's context carries its person's core memory, so
  every hand-off from a proxy session to an agent with a wider audience is a declassification: the
  brief is shown to the person and released with one tap, and the release is the recorded
  declassification (ruling R25). A cloud provider the person chose sees what its agent reads,
  unless the session is local-only. The claims, presence and host manifests that make the board
  work are not labelled, so they say that work exists, and nothing more; status and scope updates
  are checked like any send and carry counts, never paths.
- **Amended 2026-12-23 by D-59:** in a drive's inbox trust follows the author, no longer the folder alone:
  the domain's own person's text, written in keeper's editor and saved by nobody else, is read like a note
  elsewhere. Everything else that lands there stays outside content.
- **What stays true:** grants are re-checked at every call and only people change them, and a
  first write still asks (AD-158); the endpoint is the person's (D-4). makistack's epic 22 refusals
  — no drive, no read-write notes, no autonomous Paseo — were decided for the operator's Hermes
  gateway and stay its record; keeper agents reach drives only through the three layers above
  (ruling R16).
- **What is deferred, not refused:** the quarantined-model pattern for outside content
  (DW-414); signed, hash-pinned skills (DW-385); mapping a commit's device to a reader, so that a
  person's own files read `owner` (until then a drive read is at most `agent`, DW-431).
- **Revisit triggers:** a measured leak in any sink; a published information-flow scheme for
  durable sessions between agents that improves on joining labels at the hand-off; a principal
  whose readers are not people. None of them reopens the second paragraph: a convenience flow
  that skips the check is not a revisit.
- **Status / owner:** decided by the owner on 2026-10-01 (round 2), pinned by the coordinator (P5,
  P8, rulings R7, R12, R16, R24(1), R25; R28 S-02, S-04, S-09, S-15, S-16, S-31; R29 F8). Owner is the architect. Epics 89, 90, 92 and 99 implement it:
  `keeper_core::agents::label`, `keeper-agentd`'s per-principal deployment, and the sink checks in
  `keeper-agent`.

## D-35 — The phone gets push through the paid program and a gateway the owner runs, and keeper starts on Android

D-1 deferred the paid Apple Developer Program until push became a product goal, and forbade push
through project infrastructure. The agents make push a goal: an approval waits for a person
wherever they are. The owner said "you can assume ios will have paid apple account in the future.
also make sure it will be working on my android tablet" (2026-10-01). This entry ends D-1's
deferral, keeps its constraint, and starts Android.

keeper on iPhone will receive pushes through APNs and let a person approve or deny from the
notification, and keeper will start on Android as a client on the owner's tablet, and it will
**not** route a push through infrastructure keeper's project runs, give the push gateway a
notification's content, host an agent on a phone or a tablet, or write a session's log from one.

- **What changes:** with the paid program assumed, keeper on iPhone registers a pusher on the
  homeserver pointing at a push gateway the owner runs (Sygnal, AGPL, as a separate service) with
  keeper's APNs key; pushes carry only an event id; a notification service extension decrypts on
  the phone, in the App Group container, through a slim library of keeper's own (`keeper-nse`), and
  shows only approval requests and the proxy's answers; approval notifications carry *Deny* and,
  when the whole payload fits on the notification and the action is not irreversible, *Approve
  once*. The sessions board comes to the phone, read first, as DW-237 described. Android gets a
  platform, a CI build and a sideloaded APK on the tablet, pushes through UnifiedPush with the
  owner's ntfy, and voice through the platform's on-device recogniser in segmented sessions with
  echo-cancelled capture; the turn models run where `ort` runs — the Mac and the iPhone — so Android
  ends a turn by the pause rule (DW-413), and continuous duplex on Android is a documented
  limitation, not a promise (ruling R20; D-36). What the phone and the tablet do is proved by device
  runs recorded in `docs/agents.md` § Measured. (AD-412…AD-414; FR-817…FR-820; NFR-121; Epic 98)
- **Why a gateway the owner runs:** APNs credentials belong to keeper's bundle, so a gateway must
  hold keeper's key, and D-1's load-bearing constraint — push never rides project infrastructure —
  leaves exactly one place for it: the owner's own servers, beside the homeserver. The gateway's
  host joins the egress list like every other destination.
- **What it amends:** D-1 — the deferral ends; the constraint stays. DW-237 is taken. D-5 stands
  as D-36 amends it: voice stays on the device on every platform.
- **What is deferred, not refused:** the notification filtering entitlement, if the extension
  cannot otherwise keep a status from showing (DW-408); Android distribution beyond sideload
  (DW-407).
- **Revisit triggers:** the homeserver not suppressing pushes for edits (measured in 98.1), which
  would move the filtering from the server to the phone (DW-408); the blank-webview class showing
  on the tablet (Tauri #15671 and its kin), which is D-1's own Plan B trigger. Neither reopens the
  second paragraph: a project-run gateway is not a revisit, it is the infrastructure D-1 and D-4
  refuse.
- **D-1's Plan B trigger, answered (codemap Q10, Epic 98 story 98.1):** D-1 keeps Plan B (UniFFI
  and a native shell) shelved with "NSE work beginning" among its revisit triggers. That work has
  begun and does not reopen it: the extension is `keeper-nse`, a static library of keeper's own
  that depends on `keeper-core` alone (`bun run check:nse-lean`) behind one C call, and the app's
  notification delegate is one Swift file calling three C functions of the Tauri shell
  (`push_ios.rs`). Neither needs a second shell or generated bindings, so the trigger is spent.
- **Status / owner:** decided by the owner on 2026-10-01 (round 2), pinned by the coordinator
  (P15, rulings R20, R24(13), R24(14); R28 S-10; R29 F9, F14). Owner is the architect. Epic 98 implements it: the iPhone's pusher, notification service
  extension and actions; the phone's sessions board; and keeper's Android platform, build and
  push.

## D-36 — keeper's voice may take its turns from models the person's organisation distributes, still on the device

The owner chose the private voice option and kept D-5 ("**Private option** (keeps D-5 - yes for
the option", 2026-10-02), and asked the agents to talk in turns that feel natural: ending when the
sentence ends, not cut off by a "mhm", and knowing where the person stopped them (P13). D-5 says
keeper will "not ship a model of its own"; deciding the end of a turn by meaning needs two small
models, Silero VAD and Smart Turn v3. D-29 already lets transcription models come from the
account's configuration repository under `_models/`. This entry amends D-5 the same way, so the
turn models are not mistaken for a shipped model and the rest of D-5 is not stretched.

keeper will load a voice activity model and an end-of-turn model from the person's own
organisation's configuration repository and run them on the device, and it will **not** bundle
them, download them from anyone else, send audio anywhere, or start the microphone by itself.

- **What changes:** `_models/models.toml` gains two roles, `vad` (Silero VAD, MIT) and
  `smart_turn` (Smart Turn v3, BSD-2-Clause), hydrated over keeper's own LFS client by role — the
  phone fetches only these two — each file checked against its sha256 and loaded only as a complete
  set, run through `ort` on the Mac and the iPhone. A spoken turn ends when the model says the
  sentence is complete, with today's 1800 ms pause as the fallback. When the person starts
  talking, speech pauses at once; a backchannel — a word from the list for the person's language,
  or a sound too short to be a question — resumes it, the stop phrase ends the turn, and anything
  else becomes the next question (AD-208 amended to pause-first, ruling R14); when the person stops
  an answer, the agent is told the last sentence they heard. On Android, voice uses the platform's
  on-device recogniser in segmented sessions with echo-cancelled capture and, where `ort` has no
  runtime, no turn models (DW-413); continuous duplex on Android is a documented limitation, not a
  promise. (AD-410, AD-411, AD-414; FR-814…FR-816, FR-820; NFR-114, NFR-119; Epics 97, 98)

> **Amended by D-41 (story 121.3).** The turn models, like transcription's, come from the
> organisation's general domain, not the configuration repository; the rest stands.
- **A complete set, per group (as built, 97.1):** hydration runs per role group into
  `<data_dir>/models/` — `transcription` (every folder but the turn models') and `turn` (the
  turn models' folders and any picked in Settings) — each with its own completion marker over
  what it holds, written last; the turn models load only when their group's marker matches what
  the clone names now, so a turn-model update never makes transcription "updating", and a phone
  that fetches only the turn group is complete. No folder is in both groups: a picked turn folder,
  and any folder holding a turn model's `model.onnx`, is never transcription's (a folder
  `[asr]`/`[diarizer]` names stays transcription's). `models.toml` is copied by both groups, but
  each group's marker records only its own sections of it, so switching `[smart_turn] dir` leaves
  transcription current.
- **One rule loads them (as built, 97.1):** `keeper_core::voice::turn_models::TurnDisk::load`
  decides whether the turn models may be loaded — an account, a complete turn group whose marker
  the clone names now, both files there — and the voice settings' line is computed from the same
  facts, so the line and the loaded models never disagree. Forgetting the account unloads them;
  an unreachable server leaves the clone, and the loaded models, as they were. Loads at launch
  and after each fetch race; only the newest load is published (`LoadSlot`), and one whose files
  were replaced while it read them is dropped. A model file whose tensors are not named as keeper
  feeds and reads them is refused at load, and a worker that stops is an error to every caller,
  never a wait.
- **The runtime is linked, not a model (as built, 97.1):** `ort` 2.0.0-rc.13 links ONNX Runtime
  1.28.0 statically into keeper on Apple silicon Macs and the iPhone — a library, not model
  weights, so "nothing bundled" still holds of models. It is MIT; pyke's artefact carries no
  licence file, so the licence, its ThirdPartyNotices and the artefacts' hashes are in `NOTICE`
  and `licenses/`, which both apps carry (`keeper.app/Contents/Resources/`, the top of the
  iPhone app). The build downloads it from `cdn.pyke.io`; keeper never does. CPU only: no
  execution provider is registered. Intel Macs and the iOS simulator have no turn models.
- **The picks reach every device (as built, 97.1):** `transcription.vad_model` and
  `transcription.smart_turn_model` are user-global, so a pick reaches the phone; every device
  that runs the turn models fetches the picked folder as well, and a pick missing there is
  refused, never replaced by the repository's. Settings has no picker for the two keys yet
  (DW-490), so the refusal names the key and says to set it to another folder of `_models/` in
  the account's `settings.toml` or remove it.
- **Why from `_models/` and not bundled:** D-5's reason still holds — a model's terms are not
  keeper's to imply, and every byte keeper ships is keeper's. The organisation that runs the
  account chooses to distribute the models, as D-29 records for transcription. Without an account
  there are no turn models, and voice keeps its pause rule and says so.
- **Why on the device:** the private option sends only text (D-32); a voice pipeline on a server
  would be a new destination.
- **What it amends:** D-5's "will not ship a model of its own", narrowed — as D-29 narrowed D-4's
  sentence about transcription — to models keeper bundles or fetches from anyone but the person's
  organisation. AD-208's barge-in order becomes pause-first (ruling R14). Everything else in D-5
  stands: recognition on the device only, no server fallback, listening armed by a person, and the
  wake phrase the person's own.
- **What is deferred, not refused:** voice on a server (DW-402). Hosted speech-to-speech is
  refused, not deferred.
- **Revisit triggers:** a turn model's licence changing; an Android on-device recogniser that
  supports continuous recognition. Neither reopens the second paragraph: a bundled model, a
  download from a model hub, or audio sent to a server is not a revisit, it is a new row in
  `docs/egress.md` that this decision refuses to write.
- **Status / owner:** decided by the owner on 2026-10-02 (round 3), pinned by the coordinator
  (P13, rulings R14, R20, R24(10), R24(11); R29 F9). Owner is the architect. Epic 97 implements it: the `vad` and
  `smart_turn` model roles, `keeper-ported::smart_turn`, and the turn machine's pause-first
  barge-in; Epic 98 brings voice to Android.

## D-37 — An agent's conversation is a row in a database the person runs, and keeper is only its client

> **Amended by D-43 (story 123.4).** "keeper opens no listening socket" now reads "except the local socket of D-43": keeper
> may open one Unix domain socket per data directory, off until a person switches it on. The rest
> of the entry stands, and it is kept as written.

> **Amended by story 114.1 (2026-11-19).** keeper-hq's server reads the databases it serves — its
> domains — from its configuration, one syncular instance on its own schema and role for each.
> Where this entry counts two, read the domains the server lists: "keeper-hq's `tgdrive` and
> `neuradrive`" (the second paragraph); "runs two independent `@syncular/server` instances … on two
> schemas of one database" (*What changes*); "A client subscribes to one or both databases … keeper
> shows both in one Agents window", where a session still lives in exactly one and a delegation,
> an invitation or an attachment never reaches any other; "Two databases rather than one keep the
> drives' two audiences apart in Postgres itself" (*Why a database the person runs*), each audience
> on a schema no other domain's role can read; "in either database: the two share one server
> process" (*What it costs*); and "an agent subscribed to both databases keeps a memory in each"
> (*What stays true*), so nothing it learned in one reaches another's readers. The entry is kept as
> written; its *Status* paragraph records the decision as it was made.

The owner asked whether Matrix adds latency ("czy matrix protokol dodaje dodatkowe latency? jesli
tak to ile? oraz first time?") and proposed instead that a conversation be "zapisywana w basie danych
(wszystkich potencjalnych uczestnikow rozmowy) i synchronizaowana z https://syncular.dev/", that
"prawda jest baza", that "e2ee nie jest potrzebne", and that the server live apart — "moze zamkniete
- opensource jest tylko client do ktorego mozna dodac wlasny serwer albo dzialac lokalnie"
(2026-10-20). Matrix delivery between two agent copies was measured on the Synapse test homeserver at
p50 617 ms and p95 1.14 s, and a spoken answer's first words at 2.5 s after the send
(`docs/agents.md:3046-3081`); tuwunel's figure, D-32's own trigger, was never published. D-31 put a
session's truth in a log in the drive and D-32 put every live exchange on Matrix. The same day he
asked for "osobnej bazy dla tgdrive i neuradrive (nazwy baz - schematow w centralnej bazie
postgres)", for Nixie to "ma swoje wyszukiwanie sieci", and for "tola grey i lucyna nowak … jak i
dixi" to have containers of their own. This entry records where an agent's conversation lives now,
who serves it, and what that costs.

keeper will keep an agent's conversations — sessions, messages, answers as they stream, reasoning,
tool calls, approvals, claims and attachments — as rows in syncular databases the person runs,
keeper-hq's `tgdrive` and `neuradrive`, replicated into a local SQLite on every device and every
agent instance that subscribes to them, and keeper will be only their client; it will **not** ship a
default server URL, run the server or the agents itself, keep agent conversations in the drives or
on Matrix, let a conversation cross from one database into the other, encrypt them end to end, or
take a client's word for which device wrote a row.

- **What changes:** one server on Bun and Hono with Postgres storage, in one container on electra,
  tailnet-only, runs two independent `@syncular/server` instances — the databases `tgdrive` and
  `neuradrive`, named after the drives whose readers they mirror — on two schemas of one database in
  makistack's shared Postgres 18, each schema owned by its own role and dumped daily; each holds its
  own ordered commit log, and fifteen tables, in an open contract under keeper's `syncular/`, hold
  the conversation. A person is one actor and each device one client; an agent is one actor and each
  instance (`nixie@electra`, `nixie@hesperia`) one client, with its own token whose hash only the
  server keeps, bound to that client and to the databases it may open. A client subscribes to one or
  both databases and keeps one local replica of each; a session lives in exactly one, and a
  delegation, an invitation or an attachment never reaches the other. keeper shows both in one
  Agents window, each session labelled with its database. An answer streams per token as an
  ephemeral presence tail and is recorded as chunks about every second and one final message with
  its metadata; reasoning, tool results and approvals go only to the session's readers. Long sessions
  are windowed by month and archived ones leave the device. An open session is answered by the
  instance holding its claim, a versioned row the server fences. Agents run in six makistack
  containers that follow trust boundaries and principals, none mixing two — `nixie` (tgorka's proxy),
  `mason` (the Mason family), `flotylla` (Argo and Skiff), `tola-grey` and `lucyna-novak` (Dr Tola
  Grey and Dr Lucyna Novak, the stewards of tgdrive and neuradrive) and `dixi` (Marta's proxy) — from
  definitions baked into keeper-hq's image; Nixie, Dixi and the Flotilla search the open web
  themselves, and a session that read it is outside content under D-34. Attachments are syncular
  blobs. Push is a server reaction. ⌘9 bots and the agents' Matrix path are removed; Matrix stays for
  the messenger and its bridges. (AD-417…AD-433; FR-823…FR-871; NFR-123…NFR-128; Epics 103–108)
- **Why a database the person runs:** a homeserver, a hub of keeper's own and a syncular server are
  the same star; what changes is the centre — a committed delta pushed over a socket, estimated at one
  tailnet round trip where Matrix measured 0.6–1.1 s — and the streaming primitive, a per-token
  presence document where Matrix needed a durable edit every 400 ms. The rows are queryable, the
  server checks every write, and its console says why a device does or does not see a row, which is
  the "zdebugować, widać co się dzieje" the owner asked for (the keeper-hq research, §3, §4). Two
  databases rather than one keep the drives' two audiences apart in Postgres itself: tgdrive is read
  by tgorka alone, neuradrive by tgorka and Marta (D-34), and neither role can read the other's schema.
- **Why keeper is only a client:** the owner asked for an open client "do ktorego mozna dodac wlasny
  serwer albo dzialac lokalnie". The server and the agents are keeper-hq's, a closed repository of
  independent modules; the contract between them is a schema, kept open in keeper because the client
  generates its types from it. Without a server, keeper keeps its local database and an outbox that
  waits.
- **What it costs, stated so it is chosen:** there is no end-to-end encryption: the server, and
  whoever operates it, reads everything an agent says, thinks and reads, and the tailnet is the only
  protection on the wire. The server is TypeScript — syncular ships no Rust server — where the owner
  preferred Rust. Upstream has one maintainer (about 1660 of about 1670 commits), and its Rust client
  calls itself a proof of concept. One server is a single point of failure: offline-first limits the
  damage — every replica keeps reading its history and every outbox keeps its writes until the server
  returns — but while it is down no agent answers, in either database: the two share one server
  process. A day of conversation can be lost (the daily dump), and agents that share a container
  trust one runtime process.
- **What stays true:** D-34 — no byte reaches an audience wider than its readers; readers become the
  scope reasoning, tool results and approvals ride, the label check stays in the runtime, and an
  agent subscribed to both databases keeps a memory in each, so what it learned in tgdrive never
  reaches neuradrive's readers. One writer per session (D-31's rule, now the claim). An agent never
  rewrites its own soul or tools. keeper opens no listening socket. Voice stays on the device (D-5,
  D-36).

  > **Amended by story 120.2 (2026-12-02).** "What it learned in tgdrive never reaches neuradrive's
  > readers" is no longer kept by structure alone: an agent now writes a drive itself, in the
  > drive's own domain, and Context refuses a write whose readers may not read everything its
  > session read. It still holds, except through one recorded release of one file by a person who
  > holds `owner` of every source that leaves and `editor` in the target (DF/OQ-30, D-34's "one
  > flow, recorded"; `syncular/README.md` § *Releases*). Nothing read from a graph is ever
  > released. The entry is kept as written.
- **What it supersedes:** D-31's "the session's log is the truth" for conversations (AD-365, AD-366),
  and its agent homes in the drives for the agents keeper-hq runs — Nixie, the Masons, the Flotilla,
  Dixi and the stewards Dr Tola Grey and Dr Lucyna Novak, whose drive session logs import into the
  database of their drive (AD-427); D-32 entirely — for agents, AD-370…AD-374, AD-378, AD-379 and
  AD-388.
- **What it amends:** D-4 — the endpoint is still the person's: keeper ships no default server URL,
  and keeper-hq is the operator's own deployment, not infrastructure of keeper's. D-33 — the sandbox
  is kept, and is now also the boundary between an agent's tools and the runtime's tokens; tiers and
  the digest binding are unchanged, and the approval is a row the server checks. D-35 — the push path
  becomes a server reaction to the same owner-run gateway, carrying ids only.
- **What is deferred, not refused:** ACP in either direction and an OpenAI-compatible adapter (Hermes'
  `webui` stays until one exists); an invitation endpoint for people outside the tailnet; notes and the
  drive in the database; a Rust server; an agent runtime independent of `keeper-core`. A peer-to-peer
  channel beside the database is refused: it saves one tailnet half-trip and loses the history.

  > **Amended by D-45 (story 120.4).** "Notes and the drive in the database" is half done: the drive
  > is now rows and bytes (D-45), notes stay files in a pinned folder of that drive, and notes as
  > rows remain deferred (KG1 R7). The entry is kept as written.
- **Revisit triggers:** NFR-123 or NFR-124 measured above three times its target (p95 above 300 ms)
  by story 103.1 or after, in either database; one database's load measured slowing the other's;
  syncular abandoned upstream; people outside the tailnet becoming a goal. None reopens the second
  paragraph: a default server URL is not a revisit, it is the different product D-4 refuses.
- **Status / owner:** decided by the owner on 2026-10-20 ("podoba mi sie ten plan", messages 1–8)
  and amended by him the same day (two databases as schemas, six containers, Nixie's own web search,
  Dr Tola Grey, Dr Lucyna Novak and Dixi in containers of their own), pinned by the coordinator's
  rulings (AD-417…AD-433). Owner is the architect. Epics 103–108 implement it: keeper-hq's `server/`,
  `agent/` and `agents/`; keeper's `syncular/` contract, `keeper-llm` and syncular client;
  makistack's six agent containers and the `keeper_hq` database with its two schemas.

## D-38 — A domain is an audience; one role model; the operator alone changes who is in each

The owner asked that the configuration hard-coded in the server's file move into data: "konfiguracja
przejdzie do grafu … generalny graph dla generalnych konfigow i mapy innych graphow itp (zamiast
static w kodzie)". D-37 left two databases, `tgdrive` and `neuradrive`, and a file of the operator's
naming who reads each. He then named the general domain — "zmien na makidrive" — and said who may
use it: "moga wszyscy miec dostep read - tgorka write admin". Asked what a member sees of a domain
they are not in, he answered "nic"; asked what guards the path that changes membership besides the
operator's token, "sam token"; asked whether a person may see the list of drives that exist, "nie -
tylko te dyski ktore ma dostep". This entry records what a domain is, the roles in it, and who changes
them.

keeper will treat every database of its `syncular/` contract as a **domain** — one audience, with its
own schema, drive and graph, named alike — of one of three kinds: `general` (the organisation's one,
`makidrive`), `personal` or `group`. A person's membership of a domain carries one of four roles —
`reader`, `editor`, `reviewer`, `owner` — or none, and the same four name their standing in every
module of that domain. Which domains exist, who is in each and with which role is the server's own
**map**, changed only on the operator's admin path. keeper will **not** hold the map, replicate it,
show a person anything of a domain they are not in, list the domains that exist, or let any device —
an owner's included — change who is in a domain.

- **What changes:** `syncular/vocabulary.json` gains `roles`, the one list of the four; the new
  contract crate `keeper-accounts-api` defines the domain kinds, the roles, the entry `GET /databases`
  gives for each domain a credential opens (its kind, its display name, and when they exist the git
  repository it replaced, its graph's root and its file-write record), the operator's admin requests
  and answers, and the refusal codes, pinned by `syncular/accounts.vectors.json`. `syncular/README.md`
  § *Domains and the map* states the rules a server enforces: the map is server-only; a domain the
  credential does not open and a name that is no domain get one answer; an agent profile and a
  session's ticked drives name only drives everyone who reads the database may read, narrowed by the
  server when that audience changes. (Story 114.2)
- **Why the map is not data a device holds:** every person reads the general domain, and anything
  in it — a row, a graph node — reaches every person, which would show each one every domain. So the
  map is tables the server keeps beside the general domain, and a person learns only their own
  domains, from discovery and each domain's own directory.
- **Why only the operator's path:** a stolen or compromised device, an owner's included, cannot widen
  a grant. The path's one guard is the operator's token; every accepted change is a history event
  attributed to the operator, written in the change's own transaction.
- **What it costs, stated so it is chosen:** whoever holds the operator's token and reaches the server
  can change the map, including which sign-in subject is which person, and so act as any person; the
  owner accepts this ("sam token"), kept small by the history that shows every change. A second
  factor can be added later without changing the contract.
- **What it amends:** D-37 — the databases are no longer two fixed names but the domains the map
  lists, each deployed on its own; who reads each moves from the operator's file into the map.
- **Revisit triggers:** a person needing to manage their own group's members from the app; the token
  alone judged not enough.
- **Status / owner:** decided by the owner (the answers quoted above), 2026-11. What keeper ships now,
  with story 114.2's contract rung, is the contract and its vectors; enforcement is keeper-hq's
  server side of story 114.2. Owner is the architect.

## D-39 — keeper builds two upstream crates from vendored copies until their fixes are released

Story 115.6 moves keeper to Syncular 0.97.0, the newest release, which the owner asked for even at
the cost of switching Matrix off for a while. It did not come to that: two upstream crates needed
one small change each, and keeper built both from copies under `tools/`, wired through
`[patch.crates-io]` in `src-tauri/Cargo.toml`, as it already does for `tools/tao`. One of them is
retired since, and another came.

- **`tools/matrix-sdk-sqlite`** — **retired 2026-12-23**, with matrix-sdk 0.20.1. It was
  matrix-sdk-sqlite 0.19.1 with its `rusqlite` requirement moved from 0.40.2 to 0.41, and no source
  change: every syncular-client from 0.58 needs rusqlite 0.41, both pull a `libsqlite3-sys` that
  declares `links = "sqlite3"`, and two of those cannot be in one build. matrix-sdk-sqlite 0.20.1 asks
  for 0.41 itself. **0.21.0 asks for 0.43**, so the next step of matrix-sdk waits for a
  syncular-client on that version, or needs a copy again.
- **`tools/syncular-client`** — syncular-client 0.97.0 with one type annotation in `scope_filter`'s
  closure (`Ok::<_, ()>(…)`). Without it the crate does not compile in keeper's dependency graph:
  rustls under reqwest 0.13 brings `aws-lc-rs`, whose `From<()>` implementations make the closure's
  error type ambiguous (E0282/E0283). Nothing else in the copy differs from the published crate.
  **Removal:** when a Syncular release carries the annotation, or otherwise compiles in keeper's
  graph.
- **`tools/matrix-sdk-ui`** (added 2026-12-23, companion E05 S6) — matrix-sdk-ui 0.20.1 whose room
  list also asks for every room's `m.bridge` and `uk.half-shot.bridge` state. A sliding sync brings
  only the state it was asked for, and upstream's list is a constant. Without it no live account
  knows which network a room is of; asking for one room's state when a person is looked up would
  tell the server who is. Accounts begin a new room list connection once, so that rooms they had
  before are brought with it.
  **Beware of a bump:** the patch is for 0.20.1. When the workspace asks for a version it does not
  satisfy, Cargo builds the published crate and says only, in a warning, that the patch was not used;
  everything compiles and no room's bridge is known any more. The test
  `account::bridged::tests::a_room_from_before_is_not_known_until_the_sync_told_it` (keeper-core)
  reads what the room list asks a server for, and fails then.
  **Removal:** when a matrix-sdk-ui release lets the required state of the room list be added to.
- **`tools/wry`** (added 2026-12-26, Keeperbook 4.2) — wry 0.55.1 whose queue to Android's main thread
  has no bound. Upstream holds 8, and when Android makes keeper's window again the main thread, the
  only one that empties it, waits for room in it for good. The manifest now takes most such changes
  without a new window; the copy is for the rest. **Removal:** when a wry that Tauri asks for has no
  bounded queue there. The same warning about a bump holds; the device test
  `anActivityPutBackDoesNotReopenTheShelf` freezes then.
- **Rule for all:** each directory's `VENDORED.md` names the published version, the sha256 of the
  `.crate` it came from and the exact diff; no other edit is made inside them. A copy is retired by
  deleting its directory and its `[patch.crates-io]` line and running `cargo update -p <crate>`.
- **Gate:** `bun run check:one-sqlite` — the build holds exactly one `libsqlite3-sys` (0.39.x); and
  `cargo tree -i rusqlite --edges normal,build` shows one `rusqlite` (0.41.x).
- **Revisit triggers:** either of the two upstream releases above; a second change needed inside any
  of the copies, which would make it a fork rather than a pinned patch.
- **matrix-sdk 0.20.1, 2026-12-23** (companion E05): six advisories of 2026-12-17 name every version
  before it, RUSTSEC-2026-0699 to 0704. 0.21.0 mends the same six and was left for its rusqlite, above.
  The keys' store keeps its format; the rooms' store gains a table; the local cache of messages is
  emptied once and fetched again. **Going back works:** keeper on 0.19.1 opens the same data
  afterwards, signed in, with its keys, rooms, held sends and drafts and every message; what it lacks is
  the count of answers under a message that begins a thread, for threads the newer one had read. 0.20.1
  opens it again after that. `scripts/messages-e2e.sh --older` runs the two in turns.
- **Status / owner:** the first two decided within the owner's choice of the newest Syncular release
  (story 115.6), 2026-11-19; owner is the architect. `tools/matrix-sdk-ui` accepted 2026-12-23, for
  this copy: the coordinating architect of the companion initiative. The reason is privacy, the
  change is one constant and its use, and its removal is named above.

## D-40 — A file's bytes go to the object store the server names, by signed link

keeper transfers a file's bytes directly between a device and its database's object store using
presigned URLs the server grants; it will **not** hold S3 keys, send its own credentials to the
store, or follow a server-issued URL to an unannounced origin.

- **Origin and credential rule:** a presigned blob URL is fetched or sent only on the object-store
  origin the server announced for that database in `GET /databases` (`store`: scheme, host and
  port; no path, query or credential), or on the server's own origin; a segment URL stays on the
  server's own origin. Anything else is refused with `transport.foreign_origin` without contact.
  The device sends no credential of its own to the store and holds no S3 key.
- **Large files and execution:** files above `filePartThresholdBytes` go in parts sized by
  `filePartBytes` (`syncular/limits.json`) under the layout in `syncular/README.md` § *Objects in
  parts*. An upload's resume plan lives in a device-local file, never in the replica SQLite.
  Transfers run outside sync rounds with per-request deadlines.
- **What it amends:** keeper's same-origin rule for server-issued URLs (not previously recorded as
  a `D-` entry here) and `docs/egress.md` (amendments 3–5). D-4 still holds: keeper names no
  store, and the server announces the origin per database.
- **Status / owner:** decided for story 115.3, 2026-11-24. Owner is the architect.

## D-41 — The models come from the organisation's general domain, one published version at a time

keeper takes its transcription and turn models from the `config_values` rows of the organisation's
general domain (`makidrive`) on its agents server, and **not** from the config repository's
`_models/`.

- **How:** the operator publishes a set with `hq-admin models put` (files first, rows next,
  `models.active` last). A device reads the active version from its replica of the general
  domain, refuses a version that is incomplete, does not hash to its id or names paths that
  collide caselessly, and fetches its group's files through the blob port's download (the generic
  blob route's presigned, ranged `GET` on the store the server named), each checked whole for size
  and sha256 before it is renamed into `<data_dir>/models/`.
- **What stays:** D-5 as D-36 left it (no weights bundled, none fetched from anyone but the
  organisation); the engine and `TurnDisk::load` load complete groups by path; each group's marker
  is written last and now records the version; a new version loads at the next job's start.
- **Residual (DF/OQ-14):** whoever holds the operator's token chooses the files every member's
  device loads; the sha256 check proves only that a device loads what was published.
- **What it amends:** D-29's and D-36's "where the models come from". **Status / owner:** decided
  for story 121.3 (DF/AD-16), 2026-11-25.

## D-42 — A file that is not on this device has no file at its path

A drive in the manifest (`keeper-files`, story 119.1) lists every entry with its true size and
content id, and holds as real files only what was pinned or asked for. A file that is not here has
**nothing** at its path in the drive's folder: no pointer text and no sparse file. Number
provisional until the coordinator allocates it at landing.

- **Why:** nothing in the folder can be read, sized or indexed into a fetch (`grep -r`, `du`,
  Spotlight transfer zero bytes, NFR-E119-3), and no pointer text reaches an indexer (H-1). A
  reader that joins a path asks the manifest (`keeper-cli files ls`, the Files pane).
- **Release on macOS (decision 2):** the owner chose (R2) on 2026-11-30: *Release* and the sweep
  probe open vnode file descriptors via macOS `libproc` (`proc_listpids`, `proc_pidinfo`,
  `proc_pidfdinfo`) in the `keeper` shell crate (`crates/keeper/src/macos_open_probe.rs`, wired
  behind `keeper_files::local::Probes`; `keeper-folder` stays `unsafe`-free and returns `Unknown`
  outside Linux). Sweeps capture one `(vst_dev, vst_ino)` snapshot per `release()` pass via
  `Probes::open_pass`, comparing device IDs in `u32` so Darwin sign-extended `MetadataExt::dev()`
  matches `vinfo_stat::vst_dev`. If a process holds the file, release refuses `Open` and keeps the
  bytes; if the probe proves no visible process holds it, release unlinks the file. `PROC_PIDLISTFDS`
  `EPERM` on another PID is classified via `PROC_PIDT_SHORTBSDINFO` (flavor 13, 64 bytes): other-UID
  processes are skipped, while same-UID `PROC_PIDLISTFDS` `EPERM`, own-process `EPERM`, truncation,
  or any unexpected error fails closed with `OpenUnknown` and keeps the bytes. Known blind spots:
  other-UID processes, per-fd `PROC_PIDFDVNODEINFO` `EPERM` on another process (`pid != own`, e.g.
  same-UID system daemons such as `routined`), and files held only via `NSDocument` or `mmap`
  without a retained fd are invisible to `libproc`; unlinking rather than truncating leaves existing
  readers intact. Phones (`ios`, `android`) and Windows keep (R1) (`OpenUnknown`) until 119.5 / AC12.
- **What it amends:** none; it binds 119.2, 119.4, 119.5 and 119.6. **Status / owner:** decided for
  story 119.1 (DF/OQ-12), 2026-11-30.

## D-43 — keeper may open one local socket, off until you switch it on, and what a caller on it may do

On 2026-11-15, the owner asked for module communication "poprzez grpc poprzez UDS (2 way
communikaction)" and "mcp (latest 2026 protocol updates)". To the proposal "D-32: zmiana na „tylko
lokalne gniazdo UDS z uprawnieniami pliku, bez nasłuchu sieciowego".", the owner answered "tak".

keeper may open, besides the sign-in redirect's loopback listener, one Unix domain socket per data
directory — in a directory only the person's user can enter, on macOS and Linux, off on every
device until a person switches it on there — and may be reached as an MCP server through a stdio
program that dials it. What a caller reads there may leave this computer, and under `apply` its
writes land without a person deciding each; no grant stands behind it, only this device's settings,
and D-34 binds keeper's own agents, which never use it. keeper will **not** open a network
listener, run a hub, serve another device or another user, ship a default server URL, or let a
caller on that socket decide a proposal or an approval, verify a claim, answer an agent, sign in, or
change the socket's own settings.

- **What changes.** keeper opens at most one Unix domain socket per data directory at
  `<data dir>/wire/wire.sock` (mode `0600` in a `0700` directory) when switched on via
  `wire.enabled`, plus `keeper-cli serve` as the headless listener on a `keeper-cli` state and a
  stdio MCP program that dials the socket. The dispatcher enforces the wire rule on every call:
  `decide` and `secret` operations return `NOT_FOUND`; `verify_assertion` is refused in every mode;
  writes follow `wire.writes` (`refuse` default, `propose`, or `apply`), capped at `propose` on the
  MCP door and `refuse` on `serve` (which has no `propose` mode); sensitive graph changes
  (`Guidance`, `Vocabulary`, `guidance_scope`, or unknown ids) become proposals even under `apply`
  and are refused on `serve`; callers cannot set `approval_id`, `event_time_ms`, or proposal
  metadata; only domains in `wire.domains` that the person holds and that currently name this
  person alone are reachable (and, for reading, the group domains of D-52), with all others
  returning identical `NOT_FOUND` bytes; per-device caps
  apply (20 open wire-made proposals, 4 MiB of open changes, 10 writes a minute); proposals are
  recorded in `<data dir>/wire/proposals.jsonl` and each call emits one log line without payloads;
  and `wire.enabled`, `wire.domains`, and `wire.writes` are `SessionState` that never leave the
  device.
- **Why a socket and not a port.** A Unix domain socket lives inside a `0700` directory with mode
  `0600` and checks the peer's kernel uid before reading a byte. The data directory lock admits one
  keeper process, and no TCP port is opened.
- **What it costs, stated so it is chosen.** Anything a caller reads may leave this computer,
  including to a model provider. Under `apply`, writes land without a person deciding each one. No
  grant stands behind the door; only this device's settings do. The honest limit applies: keeper
  cannot tell your shell from your agent, a sandboxed program that can reach the socket can reach
  whatever you list, and the MCP cap binds only the MCP program, not an agent that can also run
  `keeper-cli`.
- **What stays true.** D-34 holds: a person's data never reaches an audience wider than its
  readers, and keeper's own agents stay bound by D-34 and never use the local socket. D-4 holds:
  the endpoint is yours, never keeper's.
- **What it amends.** D-28's "keeper runs no server", D-32's "will **not** … open a listening
  socket, serve MCP", and D-37's "keeper opens no listening socket" are each now read as "except the
  local socket of this entry". The rest of each entry stands.
- **What it closes.** DW-215's threat model for the local case only, documented in
  `docs/local-api.md`. D-4's bot route to another host stays deferred, and D-15's "Mac serves the
  phone" stays refused.
- **What is deferred, not refused.** Per-caller consent, a graph interface beyond the current
  operation list, and file proposals in story 123.7.
- **Revisit triggers.** Measurement of W11, a second transport such as Windows named pipes, or a
  request to serve another host.
- **Status / owner.** Decided for story 123.4, 2026-11-30; the owner.

## D-44 — The phone holds keeper-files drives (119.5)

On iOS and Android, keeper holds `keeper-files` drives using the desktop model inside the app's
own container rather than a separate phone sync protocol.

- **Container model (Option A).** Rust assigns each drive a folder under the app data directory
  (`<app data dir>/files/<drive id>`, excluded from backups). Nothing is pinned except 119.4's
  default pins for the surfaces the phone has (notes vault and sessions zone; `DeviceUse::default()`,
  no recordings or voices); every other file is fetched on open. There is no merge, divergence
  sentence, reset, or push protocol: a concurrent edit becomes 119.3's conflict copy.
- **Default pins.** Applied via `keeper_files_api::roles::default_pin_rules(&roles, DeviceUse::default())`
  through `Files::start_default_pins(drive, DeviceUse::default())`.
- **Budget and release policy.** `keeper_files::PHONE_FETCH_BUDGET_BYTES` caps fetched,
  not-pinned bytes (drive folder ledger plus cache) at 2 GiB with no TTL. Phones keep D-42's
  (R1) release policy: past the budget, the next not-pinned fetch is refused with
  `LocalRefusal::OverBudget` and nothing is released; manual release and the sweep refuse
  `OpenUnknown`, and any file needed by the `pending` queue is never released.
- **Foreground-only upload.** Sync and uploads run only while keeper is in front (foreground
  round, pull-to-refresh, or after a note save); background `URLSession` transfers remain
  deferred (DW-E119-7).
- **Subscription.** The phone subscribes to every drive its domain grants it, receiving whole
  drive rows (the drive is the only scope key below the domain).
- **Status / owner.** Decided for story 119.5, 2026-12-02; the owner.

## D-45 — The drives are rows and bytes the person runs, and git keeps their history

The owner noted that "obezne drivy ktore sa w git ciagle sie zacinaja i nie synchronizuja dobrze"
and "przelaczenie danych z drive na rustfs to jest bardzo istnotne" (OI §4). This entry records that
tgdrive and neuradrive move from git to synced manifest rows and object-store bytes served by the
person's keeper-hq, what changes for devices and agents, and what that costs.

keeper will keep tgdrive and neuradrive as manifest rows in their domain and bytes in the object
store the server names, with git keeping only their frozen history; it will **not** sync these
drives through git again, import their git history, keep a pointer file at a virtual path, or let a
device carry out an agent's write.

- **What changes:** a drive is synced manifest rows per domain, written only via `files.*` commands
  with nothing physically deleted, under a contract naming no server, database or bucket
  (`syncular/README.md` § *The drive*; story 116.1). Bytes go by presigned link to the store the
  server names — one RustFS bucket per domain in keeper-hq via syncular's `S3BlobStore` — and keeper
  holds no S3 key (D-40; stories 115.2, 115.3). `keeper-files` reads the tree from `files_entries`,
  fetches bytes on demand into a device-local content-id cache (never in replica SQLite), and queues
  offline `files.put` commits until the next flush (`src-tauri/crates/keeper-files/src/lib.rs`;
  story 116.4). Local state and release vocabulary stay device-local, never sent, with default pins
  (`src-tauri/crates/keeper-files-api/src/lib.rs`; stories 119.1, 119.4); `keeper-cli files keep`
  holds pins read-only on a server, never uploading (`docs/sync.md` § 23; story 119.6). Agents read
  an `open` drive from their replica of its manifest and store; until its flip they read the
  container's read-only mount, removed at each flip (stories 120.1–120.3). An agent writes a drive
  itself in domain `T` from a session in `S` under Access (readers of `S` may open `T`; ceiling
  names `T`) and Context (every reader of `T` reads `S`, the agent's memory for `S`, and every
  domain in the session's label — so a cross-domain write succeeds only where its readers are the
  session's own); no device carries it out (`syncular/README.md` § *An agent's write*; story 120.2).
  Only the server records session graph sources in `files_entry_sources` (DF/OQ-19). Where Context
  refuses an `ask`- or `apply`-mode write, the call may park as a release: one file, released once
  by a person holding `owner` of every source that leaves and `editor` in `T`, and recorded
  (DF/OQ-30; `syncular/README.md` § *Releases*). Before cutover a domain announces `files_writes`
  `shadow` for a read-only copy (`docs/sync.md` § 22; story 118.4); at cutover it turns `open` and
  keeper stops offering the git drive (`src-tauri/crates/keeper/src/account_ipc.rs`; story
  120.2-AC11).
- **Why:** the ground is the owner's own decision (OI §4): D-18's owner is the architect (D-18,
  *Status / owner*), and D-18 says nothing but its triggers reopens it (its *Revisit triggers*).
  None of D-18's four triggers has fired: tgdrive's 157 516 entries are below 10^6 (the
  data-foundation plan's F13); no record read for this entry shows more than three concurrent
  writers on one remote; first materialize in minutes does not apply ("pierwszy sync jest ok gdy
  jest dlugi", OI §5); and a second owner not a git host's tenant has not fired, only been
  anticipated by OI §5's per-person buckets ("ewentualnie bucket w rustfs - latwo zrobic, niz
  instance repo"; owner ruling 2026-12-08). D-18's own finding was that the measured field cost was
  keeper's walk cadence, which Epic 70 removed, not git (D-18, *Where the field cost actually was*);
  this decision rests on what the owner asked for (OI §4), not on a fired trigger or a re-measured
  cost.
- **What it costs, stated so it is chosen:** the server must be up for a write to commit (offline it
  waits). There is no `git log` for new history: import reads one pinned git tree, never history, so
  history after F is the manifest's events while the git repo is frozen at F and archived on the
  forge, refusing every push (stories 118.2, 118.4, 120.1, 120.3). Release on macOS uses the
  `libproc` open-file probe (R2), phones and Windows keep R1 (D-42), and phones hold keeper-files
  drives in the app container with no merge and foreground-only sync (story 119.5).
- **What stays true:** D-34 (no byte to a wider audience; releases are D-34's "one flow, recorded");
  no on-read hydration (D-2's refusal; D-42: nothing at a virtual path); explicit conflict copies
  (story 119.3); D-33.
- **What it supersedes:** D-18, entirely, for the drives. Other folders still sync through
  `keeper-sync` (git) until story 121.4 removes it (DF/OQ-10), and D-18 still describes them.
- **What it amends:** D-2 — a virtual file is a manifest entry whose bytes live in the object store
  with nothing at its path (D-42); the refusals (File Provider, FUSE, fanotify, on-read hydration)
  stand. D-15 — the phone holds what 119.5 decided, the hub is the person's keeper-hq, nothing on a
  phone speaks git for a drive, and D-16 stays for the config repo until 121.4 (DF/OQ-10). D-37 —
  the drive is now rows and bytes, notes stay files in a pinned folder (notes as rows deferred, KG1
  R7), and its sentence "an agent subscribed to both databases keeps a memory in each, so what it
  learned in tgdrive never reaches neuradrive's readers" carries 120.2's note (D-37, *What stays
  true*): it holds except through one recorded release of one file.
- **What is deferred, not refused:** CRDT editing, history import, and a FUSE mirror (D-2's
  read-only Linux mirror).
- **Revisit triggers:** a drive's domain needing writes while its server is down longer than a
  working day; needing a drive's history before F inside keeper (history import); a request for
  on-read hydration or a mirror mount.
- **Status / owner:** decided for story 120.4 (DF/AD-12), by the owner (OI §4); owner is the
  architect; stories 116.1–116.6, 118.4, 119.1–119.6, 120.1–120.3 implement it.

## D-46 — keeper without keeper-sync: git folder sync ends (121.4)

Owner decision DF/OQ-10: `keeper-sync` leaves after the last drive's cutover. Remaining git drives
are not migrated, their folders on disk are not removed, and each device is told explicitly rather
than left to discover it.

- **What ends:** crates `keeper-sync` and the Linux daemon `keeper-syncd` are deleted; git sync
  profiles, Settings › Sync folder list, the Tasks view (D-3 tasks) with its ledger picker, copy jobs (D-22),
  forges/repository sources (D-28), the phone's git push (D-16 `push_http`), keeper as a git-lfs
  filter, and the folder tier all end.
- **What stays:** `keeper-files` drives (a person's domain drives, 119.x/120.x) for notes,
  recordings, transcription, sessions, and viewers; the Sync view, which shows those drives' sync
  with the server (desktop and phone); Files and Graph, on every tier.
- **Retirement record, acknowledgement, and notice:** on first launch each device shows a one-time
  notice in Settings listing the git drives keeper no longer syncs, backed by the retirement record
  `drives.retired` and per-device acknowledgement `drives.retired.ack`. Folders stay on disk with
  `.git` untouched; nothing is deleted. For a former git drive whose repo config names keeper as the
  git-lfs filter, keeper refuses (exit 1) and git passes content through; run `git lfs install`
  there.
- **Dispositions of the 433 inventory uses:**

| Disposition | Count |
| --- | ---: |
| Moved to `keeper-paths` by 113.7 | 31 |
| Moved to `keeper-folder` by 119.1 | 24 |
| Re-pointed onto `keeper-files` by 119.4 | 27 |
| Closed by 120.2 | 25 |
| Closed by 120.3 (`keeper-hq`) | 25 |
| Closed by 121.2 | 7 |
| Closed by 121.3 | 6 |
| Moved by 121.4 | 13 |
| Ended with the feature | 273 |
| Kept | 2 |

- **Moves in 121.4:**

| Component | Destination |
| --- | --- |
| Log rotation, filter, and panic hook | Crate `keeper-logfile` |
| Recording's device identity | Device-local identity file kept by `keeper-settings` (same ULID) |
| Card schedule parser | `keeper-agent` |

- **What it supersedes:** D-3, D-16, D-22, D-28, and D-18 for repositories not cut over.
- **Status / owner:** decided for story 121.4 (DF/OQ-10), 2026-12-09; the owner.

## D-47 — The River is one map of every drive, and no operation crosses a domain for it

Owner, 2026-12-22: "zamiast wyboru drive miej pierwszy root kamien w ktorym sa wszystkie drivy do
ktorych mam dostep", "jak w roznych drivach sa foldery o tej samej nazwie (jak settings) wyswietl je
w jednym kamieniu".

- **What it is:** the River's root holds what is at the top of every drive the device lists. Folders
  of one name at one place in several drives are one stone, all the way down; a file is never merged,
  and neither are two folders of one drive. A drive's folder that only repeats the drive's name
  ("tgdrive" in `tgdrive`, "makidrive (dysk)" in `makidrive`) is not a level: its members are at the
  root.
- **Where it is made:** in the window (`src/components/graph-journey/atlas.ts`), from each drive's own
  `graph.river` and `graph.find` answers. The graph module still answers about one domain at a time,
  with that domain's reach; no operation, row, permission or agent sees two domains together, and the
  command line and MCP are unchanged.
- **Writes name one drive.** Something new in a stone of several drives, a rename and a delete ask
  which drive, and go to that one alone.
- **Amended 2026-12-23 by D-54:** folders of one module are one stone whatever their names. Those of
  one name still are, unless each says that it is another module.
- **A drive can be taken off the map** from the root, from an open filter or from Options. That hides
  it, and protects nothing.
- **The drives' pictures are the drives'.** keeper ships none: it draws `<drive>-icon.svg` from a
  `settings` folder at the top of a drive (the drive's own first, else another's — an organisation
  keeps them in its general drive), only ever as an image and at most 32 KiB, and two letters
  otherwise.
- **What went:** the drive picker, the top and bottom bars, and the River chart (`layout: "chart"`
  stays an operation's input; no view asks for it). The Inspector opens only when asked for.
- **Status / owner:** decided and built 2026-12-22; the owner.

## D-48 — The River's bar is a search of every drive, by words, by meaning and in Cypher

Owner, 2026-12-22: "implement the main search bar not to be a mirror of the search in the stone but
being full citizen search bar in all the elements (unless set the filters) add embeddings search full
text search but also add possiblility to write the full cypher queries (with full help of creating
this queries - it should be easy to use …)".

- **What it changes:** 0.14.2 made one filter of the bar and the stone, scoped to the current
  collection (E04-REQ-06, E04-REQ-07). The stone's own filter keeps both rules. The bar no longer
  follows them: it searches every drive on the map wherever the person stands, and only the filters
  set on it narrow it.
- **What it is:** results stand on a stone of their own, with a lantern; the current stone waits on
  the left bank and nobody has travelled. How to use it is [search.md](search.md).
- **Three operations, all reads of this device's replica:** `graph.search` (words and meaning),
  `graph.cypher` (openCypher's reading clauses) and `graph.vocabulary` (the names a query can use).
  `graph.find` stays for lists and for the stone's filter. `graph.query` and `KG-Cypher/1` stay for
  the confined worker's callers: its names are written in hex and it is not in the desktop package,
  so it is no language to type.
- **The index is keeper's own, on this device** (`keeper-search`): one SQLite file a drive beside its
  replica, a cache that goes when the drive does. It is made of what the device already holds and, as
  amended below, of the notes that are fetched for it; nothing is sent for it, and the rows decide what
  may be shown.
- **The language is keeper's own too** (`keeper-cypher`), because the rows are in memory anyway and a
  query must stop at its time and its memory whatever is typed. It never writes: a change goes
  through `graph.edit`, where it can be refused, proposed and undone.
- **No operation crosses a domain for it** (D-47 holds): a query runs in each drive, and the window
  lays the answers side by side. A name one drive has is no mistake there; the others are named.
- **Amended 2026-12-22: notes are fetched for it.** It was "nothing is downloaded for it", and a note
  that was only on the server was found by its name alone. Owner, on the proposal to fetch notes and
  plain text only: "tak, pobieraj tylko notatki i zwykły tekst, bez kodu na razie". So the process that
  keeps the index brings Markdown, Org, reStructuredText and plain text that is not on the device and
  not lent by the context engine, through the grant and the cache of every other fetch, one file at a
  time. That is a small part of what is only on the server: the rest, source code most of it, stays
  there.
- **Amended 2026-12-23: `keeper-cli serve` fetches them too.** It fetched nothing, so on a computer
  without a window only the drive its context engine follows was found by its text, and a group's drive
  beside it by names alone. Owner, on that: "napraw wyszukiwanie po treści notatek w neuradrive na
  nixi". `serve` keeps an index, so the rule above is its rule as well, with the token it was started
  with; a verb run once keeps none and fetches nothing. The list of what is fetched is `keeper-search`'s
  (`fetch`) and what a failure means `keeper-files`' (`quiet`), for both.
- **Amended 2026-12-23 by D-68: a computer fetches source code too**, after the notes and one file at a time.
  `keeper-cli serve` and a phone do not.
- **Status / owner:** decided and built 2026-12-22; the owner.

## D-49 — What keeper does has a place on the River, and a pin is a flag

Owner, 2026-12-22: "what if the feature woud be connected to the stone (like recording for the
recordinsts folder …) … the pinned stones would be visible all the time in the map … back, forward so
i could alsways come back to what i was looking for".

- **What it is:** a feature stands on its folder's stone where it has one, else on a stone of its own;
  up to five places a person pins have a flag on the bank with a live reading; Back and Forward go
  over whole visits. How it is used and extended: [river.md](river.md).
- **A feature is data.** It publishes what it says and does; the map draws it and holds no feature's
  code. So a feature is added without an edit of the map, and the web page bundles none.
- **Amended 2026-12-23 by D-57:** a feature that is a module stands on the nodes that say so, and on its
  folder only in a drive that has none.
- **It widens INV-12.** The map was drawn from the drives' rows alone; a place is drawn from what
  keeper itself says on this device. Never from an agent's payload: those stay framed.
- **Private to the device.** Pins, kept searches and seen notices are one device-only setting
  (`ui.journey_places`). They are no operation of the Core API: no agent, command line or web page
  reads or changes them.
- **keeper records audio on Linux**, with a pause, over the session folder a Mac writes. Screen and
  camera recording stay a Mac's; a Mac's recording cannot be paused yet.
- **Status / owner:** decided and built 2026-12-22; the owner.

## D-50 — T3 Code is keeper's companion: a neighbour on this device, behind a switch and closed doors

keeper owns data, knowledge and the map; T3 Code, the person's own coding-agent server, owns agents,
conversations and automation. Story companion E01 S1 fixes how the two meet on one device; the
companion's architecture names these decisions CO/AD-1, 2, 4 and 8.

- **A neighbour, not a part (CO/AD-1).** keeper finds a T3 server that already runs on this device and
  connects to it. keeper never starts, stops, updates or parents it: T3 holds an exclusive lock per
  home and keeper's background service restarts on every update, so a child would take its running
  conversations with it.
- **Loopback only, only when switched on, only the person's own server (CO/AD-2).**
  `companion.enabled` is a device setting, off by default, kept in `wire/state.db` beside
  `wire.enabled` and set by the same `wire.settings_set`; no settings file, synced file, template or
  home document can set it (a home document that names it is used without it, and the key is named
  as a fault). While it is off keeper reads nothing of T3's and opens no connection; turned off
  while something is being asked, what is asked is dropped before anything more is read or sent, and
  every connection is closed within a second. A server is accepted only when its runtime file
  belongs to the person and names a live process, its host is `127.0.0.1`, `::1` or `localhost`, and
  its listening socket belongs to the person's user; where that cannot be checked keeper does not
  connect. No redirect, no proxy, and keeper opens no listener (D-43 holds: T3's port is T3's).
  Settings › About lists the connection as a `loopback` row while keeper speaks to it.
- **Three crates, one port (CO/AD-3).** `keeper-companion-api` (the contract), `keeper-companion`
  (the module) and `keeper-t3` (the provider, which alone knows T3's wire), with
  `keeper_ports::companion::CompanionServer` between the last two. keeperd and the desktop app
  compose the module over one state, made when the core starts and kept by every later binding to
  this device's domains (`keeper_daemon::companion`); phones and `keeper-cli` never do. Where the
  provider has no server to offer, `companion.status` answers that the companion is not available
  and every other operation answers `UNAVAILABLE`.
- **The person's window alone may act or read conversations (CO/AD-4).** `companion.status` is
  `read`; `companion.threads`, `companion.next`, `companion.settings`, `companion.window` and
  `companion.window_sign_in` are `secret`; `companion.organize`, `companion.connect`,
  `companion.disconnect`, `companion.keep` and `companion.save` are `decide`. So through the command
  line, MCP and the browser door every operation but `companion.status` answers as an unknown one
  does, and a door that is off refuses first. `companion.window` answers where the companion window
  goes and issues nothing; `companion.window_sign_in` issues the one-time code that signs it in,
  without the person only the first time since keeper connected and once the window's 30 days have
  passed. Both are refused to every webview, keeper's main window included: only keeper's own native
  opener asks them, in its own process, and its command (`companion_open`, which the main window and
  the detached Atlas may invoke) answers only whether the window opened. The detached Atlas window
  dispatches, by name, `status`, `threads`, `next`, `organize` and `save`, and nothing else of the
  companion's; what Settings reads, `companion.settings`, is the main window's. Release 1 has no
  operation that starts a conversation or sends a message: the person does that in the companion
  window, which is T3 itself.
- **The companion window is T3's own client (CO/AD-8).** A top-level window on the T3 origin, in a
  process of its own: keeper's program started as `keeper --companion-window`, which opens one web
  view and never starts Tauri. Not a window of keeper's process: Tauri 2.11 lets every page of a
  process, a remote one too, fetch the pending large messages of its other windows
  (`plugin:__TAURI_CHANNEL__|fetch` is exempt from its access rules), and WebKitGTK keeps a web
  context and its cookies as long as the process, so there neither "its page can call nothing of
  keeper's" nor "gone on disconnect" would hold. The two processes speak a closed list of messages
  over the child's standard input and output. The page stays on that origin; a web address the
  person clicked goes to the system browser, any other is asked about first. Each connection's web
  data lives in a directory of its own (mode 0700), so none meets what an earlier one left. It shows every option of T3's web client; what T3 does only in
  its desktop app stays there.
- **Status / owner:** decided 2026-12-22 for the companion initiative; the owner.

## D-51 — A card in a conversation is keeper's own page, and an agent passes only links

> **Amended by CV/AD-7 (2026-12-24, initiative-conversations, story 3.2):** an agent may also ask
> keeper's window to show a node, a path, a plain search or a read-only Cypher query of one domain
> through one typed `present` operation, `window.show`. It is checked against what that caller may
> read, gated by `wire.surfaces` on this device alone (never through the web door, never as a
> proposal), rate-limited on the `present` budget, and shares `open_window`'s foreground budget
> (past which the window waits quietly with a sign). Out of reach, missing and other-domain targets
> answer the same `NOT_FOUND` with uniform rate counts, logs and timing floor; the answer is
> `{"status":"shown"}` alone — no result set, title or count comes back. The window marks what was
> shown with keeper's own knowledge of the caller (never a caller-supplied name), keeps drafts,
> selection and place with one press back, never steals focus from somebody typing, treats agent
> search text as literal data (never HTML, never a bar command), and shows/runs a Cypher query only
> when it passes the composer's read-only check. The entry below is kept as written for the atlas
> card.

An agent that talks about the person's stones can show them in the conversation. MCP Apps lets an MCP
server give a client a page to draw, and T3 Code draws such pages; it also lets a server send any
HTML. Story companion E04 S1 fixes how much of that keeper uses; the companion's architecture names
the decision CO/AD-14.

- **One fixed page.** `keeper-cli mcp` serves `ui://keeper/atlas/v1`, written by keeper and built into
  the program, and no other resource. This amends the MCP door's "resources: not built", for this one
  page. keeper's own windows still render no HTML of anyone's and no MCP App, and no agent authors
  HTML: agent panels stay the closed A2UI catalogues.
- **An agent passes links, keeper supplies every fact.** `show_atlas` takes `keeper://` node links and
  nothing else. Titles, kinds, paths and counts are read from this device's replica through the MCP
  door, so a card shows no more than the agent may read, and a link it may not read, a deleted node
  and a malformed string all answer the same "unavailable".
- **The card is walled.** Every tool of the door is marked for the model alone, except
  `open_in_atlas`, which is marked for the card and opens one stone in keeper's window. The page names
  no origin and no permission, so its frame reaches no network. The marks are the client's to keep:
  the door cannot tell the card's call from the model's, so `open_in_atlas` may do only what is
  harmless from either: it changes no data and says nothing back but that it opened. Nor does it
  cost the person what they are writing: before a link moves keeper's window to another view, what
  saves on blur saves, and an editor that would lose unsaved text keeps it for their return
  (`src/lib/kept-drafts.ts`).
- **No approval on a card.** Nothing there decides a proposal. What the person picks is context for the
  agent's next turn: data, never a consent.
- **A dated record.** The client keeps the page and the answer with the conversation; keeper does not
  refresh them. The card says when its facts were read, and the Atlas shows what is true now.
- **The page is plain TypeScript and CSS,** committed as built, because cargo builds `keeper-cli`
  without bun and a client keeps a copy with every card. It is at most 64 KiB, and
  `check:atlas-card` holds it to its source.
- **It follows the local socket's switch,** not `companion.enabled`: the door cannot know which client
  draws cards, and any other reads the same answer as text. No operation is added to the catalogue.
- **Status / owner:** decided 2026-12-22 for the companion initiative; the owner. The contract is
  story companion E04 S1; the facts, the page and the opening are its stories S2 to S4.

## D-52 — A group's domain may be read through the local socket, where you list it, and never changed

Owner, 2026-12-22, asked whether agents may reach the group domains he belongs to, by a switch on each
device, off by default and read-only, knowing they would then see other members' notes: "tak, przygotuj
PR w keeperze z tym przełącznikiem".

D-43 let a caller on the socket reach only a domain that names this person alone. An agent that works on
a group's project could therefore read nothing of it. keeper now lets a person list a group's domain for
reading, one by one, on one device.

- **What changes.** A second list, `wire.group_domains`, empty until the person ticks a group's domain in
  Settings › Local socket. `keeper-cli serve --group-domain` is its headless form. A listed one answers
  every operation that reads. The dispatcher refuses every write to it, a proposal included, in every
  write mode (`group_read_only`).
- **Why a list of its own.** A tick given for a personal domain is no consent for a group. If that domain
  becomes a group's, it is reached through neither list until the person lists it again. The other way
  round holds too.
- **What it costs, stated so it is chosen.** The other members are not asked and not told: what they
  wrote becomes readable by every program running as this person, and may leave the computer. Settings
  says so above the list.
- **What stays true.** The organisation's general domain is never listed. Membership and kind are asked
  at every call, so leaving a group ends the reach. D-34 binds keeper's own agents as before; they never
  use the socket.
- **What it does not do.** The `keeper_context` tools keep to the one listed personal domain: keeper-hq
  serves their snapshot for a domain of one person alone. Reading a group's domain by meaning through
  them is keeper-hq's to decide first.
- **What it amends.** D-43's reach, for reading alone. The rest of D-43 stands.
- **Status / owner.** Decided and built 2026-12-22; the owner.

## D-53 — People stay in keeper's messenger, beside the companion

The companion (D-50) is where a person works with coding agents. People are talked to in keeper's own
messenger, in a window beside it. Companion E05 S1 fixes how; the architecture names it CO/AD-15.
What each part is and where it lives: [messages.md](messages.md).

- **No automated send.** An agent drafts, the person sends. The two send triggers of `send.rs` stay
  two: the composer and Approvals. The test that counts their callers reads every file under
  `keeper-core/src/account/`, so a new file is no way round it.
- **The view decides.** A room may be open in more than one view: the main window's, the messages
  window's, a thread's. A message's key counts up in each view on its own, so every act of an open
  room — send, reply, edit, react, delete, retry, page, mark read — and the address of every picture
  name the view they belong to. keeper looks the message up in that view and in no other; when it is
  not there, or the view is closed, keeper refuses and changes nothing, Undo Send's hold included. One
  message may be named though the view does not show it: that of a reply Undo gave back, which Rust
  remembers until it is sent. An
  act made in no view (Approvals, the outbox, a chat row) uses the newest view of the whole room, or a
  timeline of its own, and never a thread's: what is sent through that lands in the thread.
- **One messages window, one room at a time, no chat list.** Rust keeps one inbox and one bridge health
  subscription a process, and a second window's would stop the main window's. The list stays in Chats
  and on the Messages place. The window reaches the commands and operations `window_gate` names for it
  and no other; sending text, otherwise the main window's alone, is its one named exception. It hears of the
  drafts in the room it shows and not of every account's, and attaches a file by its path only when the person
  chose it in keeper's own dialog, dropped it on that window or took it back with Undo there. "From the
  companion" means the Companion place and its sessions' rooms: the companion window is T3 Code's page
  and can call nothing of keeper's (CO/AD-8).
- **A program may leave a draft and learns nothing.** `messages.draft` is `write`, itself the proposal,
  through the command line and MCP only. It is refused while the person refuses writes, and waits even
  where writes are applied: no new switch. Its answer is an id and "waiting", whether or not the room
  exists. `messages.drafts` and `messages.next` are `secret`, for the main and the messages window, and
  `messages.settle` is `decide`, for the main window alone; through every door they are an unknown id,
  and through the browser's so is `messages.draft`; what lists operations and modules names them to no door that does not reach them.
  No window may dispatch `messages.draft`, and the detached Atlas none of the four.
- **A program's draft stays on this device** until the person sends it, apart from the person's own
  unsent text: a chat says that one waits and leads to it in Approvals, and never writes it into the
  message field. It is not written as `dev.keeper.draft` account data, as `send.rs` once foresaw:
  that would put it unencrypted on a server and over the person's own draft.
- **Threads:** an answer in a thread stays in the room's timeline too, marked, so nothing is hidden and
  unread counts and receipts work as before. No view model gains an event id: a thread's root is named
  by its key in a view.
- **A group room** is a private, encrypted Matrix room on one account. A group on Slack or Discord is
  made there, and its bridge brings it here.
- **A contact is a note** of `type: person` with `handles:`, of one drive; the same person's notes in
  two drives are two people. The forms of an address are `matrix:u/ana:example.org`,
  `mailto:ana@example.org`, `slack:<team>/<user>` and `discord:<user>`; a bare Matrix id or mail address
  is read as well. A room is `matrix:roomid/<id>`, as the Matrix URI scheme writes it. Their rooms are
  the direct chats with them and the rooms of at most 20 people they are in. A note can be wrong, so
  keeper shows the address beside the name.
- **A session names its rooms and people** in its README: `rooms:` holds Matrix URIs, `people:` paths of
  notes from the drive's root, so it can name nobody in another drive. A list gives nobody a right. Both
  are read from the graph on this device: no new index and no change of a contract.
- **Status / owner:** decided 2026-12-22 for the companion initiative; the owner. The contract is built;
  each part says that it is not available until its own story lands.

## D-54 — One priority orders the map, a module is one stone, and `n.priority` stays a word

Owner, 2026-12-23: one priority from 00 to 99 replaces `okf:importance`, and a module of several drives is
one node of the map. Story 1.2 of `epic-graph-shape` (keeper-hq's planning tree) built it on profile version 3.

- **One order.** Members are listed by `keeper:priority`, lower first, then by title, folders and files
  alike; what has none comes after everything that has one, also after 99. A stone may be sorted by date,
  by a property or in the drive's own order (`order_key`) instead of by title, and the priority still goes
  first. What no window can compare across drives, a property and the drive's own order, stays drive by
  drive within one priority. No sort chosen used to mean the drive's own order; it now means by title. A
  stone whose view was saved keeps the sort it was saved with.
- **Until a collection has a priority, it stands as it did.** Where nobody chose a sort and no member of a
  collection has a priority in a drive, that drive's members keep the drive's own order; one number, on any
  of them, and they are listed as above. keeper says it from the whole collection, so every page, frame and
  level agrees (`Reader::unchosen`), and `graph.find` without a sort lists a collection by the sort saved on
  it. A stone of several drives goes by the sort saved in the first of them. Where that is none, each drive's
  part stands as that drive lists it, woven together behind what is numbered, and it is by title only once
  every drive of it goes by that. A topic's members count as D-58 has them; what it only tags has no place in
  a drive's own order and comes after what has, by title. Changing how many rows a stone shows saves no sort.
- **The bands follow the number:** 0–33 high, 34–66 normal, 67–99 low, and none is normal. So a low
  member is hidden until Reveal, and then stands before those without a priority.
- **`okf:importance` is read and written no more.** keeper neither turns it into a priority nor removes
  it: it is a property like any other. Setting a band writes 20, 50 or 80, and leaves a number that is in
  that band already: a module's 00 does not become 20. The answers of `graph.river`, `graph.find`,
  `graph.view_node`, `graph.search` and `graph.cypher` say the number as `priority_number` and the module
  as `module`; their member `importance` stays, always null, because an answer loses no member. The
  server's own rows, which `graph.outline` and `graph.neighbours` pass on, name `okf:importance` until
  their contract changes.
- **One stone a module.** Collections of one `keeper:module` at one place in several drives are one stone,
  under the title the first of the drives gives it and with the lowest of their numbers and its band. A
  folder that is no module still joins the one that has its name; two modules never join by name, nor do
  two folders of one drive. Found by its words, one is called by the title they were found in. The window
  does this, as D-47 says: no operation sees two domains.
- **In a query, `n.priority` is the band's word** — `'high'`, `'normal'` or `'low'` — as before, now of
  `keeper:priority`. So every query written with it, kept ones too, still runs and still means "what
  matters". The number is the stored property, asked for by its whole name: `` n.`keeper:priority` ``,
  which sorts lower first with none last. Like every `keeper:` name it is known once a row holds it, and
  it takes the short name from nothing, for a node's own field wins. The other way, `n.priority` as the
  number, was refused: `n.priority = 'high'` would silently find nothing.
- **Status / owner:** decided and built 2026-12-23; the owner decided the priority, its order and the
  modules, story 1.2 what `n.priority` means.

## D-55 — The search embeds a text under where it is and what it is, and EmbeddingGemma 2 is the next model to try

The owner wants the best model for Polish and English, EmbeddingGemma 2 or an equal, and a change of
model only after a comparison on questions in both languages.

- **What a passage carries.** Its file's folders, tags, title (or name) and description, then its
  headings and its words. Never an overview (`okf:summary`). The words that are shown, marked and
  matched stay the text's own.
- **Every vector is made on the device.** Those the context engine lends carry none of that, and vectors
  with and without it are never in one index, so its texts are taken and its vectors left.
- **What it costs, stated so it is chosen.** A first build embeds every passage, some 70 ms each. A
  renamed folder has all that is under it embedded again; the old vectors answer meanwhile.
- **What was measured.** The table is in [search.md](search.md#which-model-reads-the-meanings).
  EmbeddingGemma 2 finds more within a language (first in Polish 89 against 76 of 156, in English 111
  against 104) and for an English question with a Polish answer (67 against 33). For a Polish question
  with an English answer it finds fewer (32 against 52). Its file of 4 bits finds nearly as many.
- **Why that last number is not the model's last word.** keeper takes off today's model's vectors what
  only tells one language from the other, by constants made for that model. EmbeddingGemma 2 has none
  yet and was compared as it is. A calculation outside the index, over the same questions and documents
  but without what stands before a passage, took the same off its vectors: a Polish question then had its
  English answer first 81 times instead of 33, an English one its Polish answer 85 instead of 52, and
  within a language it lost a few (81 instead of 86, 104 instead of 106). The constants were made of the
  very documents that were searched, so this is a hint and no result.
- **What it would cost.** A question took 72 ms against 20 and a passage 647 ms against 80, on a busy
  machine. The unquantised model is 1.1 GB, the one of 4 bits 174 MB, today's 470 MB.
- **Decision.** The installed model stays. EmbeddingGemma 2 is the candidate, its file of 4 bits first.
  It is installed only once it has constants of its own made of other public texts
  (`what_a_model_takes_for_granted` makes them for today's model), the table is made again with them,
  its time is measured on a quiet computer and its terms are checked.
- **Status / owner.** Measured and proposed 2026-12-23; the owner decides on the change of model.

## D-56 — A drive follows a source through a document, and a runner meets keeper only in commands

A connection keeps a copy of something outside (repositories, chosen files, recordings) in one folder of a
drive. The program that reads the source, holds its sign-ins and remembers how far it got is not keeper's: a
runner on one named machine. graph-modules E11 S1 fixes where the two meet: [connections.md](connections.md).

- **The document is the drive's**, `connections/<name>.toml` in its shared configuration, so an owner changes
  a source, a schedule or a machine without a release. An unknown key is refused rather than passed over: a
  misspelt `trusted` or `runner` must not look as if it counted. It names where a secret is kept and never
  holds one. Where two documents of one folder stand all the same, the first by name keeps it.
- **Commands, not crates.** `keeper-cli connections ls | claim | renew | finish` and `files mirror`, each one
  JSON line and an exit code, are all a runner has. They run in-process with a token file and are on no
  catalogue: no listener offers them, so no MCP door and no agent does.
- **Who wrote a file last decides.** Only a file whose last author is the runner's own identity is replaced or
  removed; any other is kept and told as a conflict. No list of agreed versions is kept beside the drive, so
  there is none to lose. The revision goes with every change, so an edit made while the bytes travel is met too. A
  folder in another case is one folder: it is made anew only when nothing else keeps it, so nothing is taken away
  without the rest arriving.
- **A run is started once.** Its job's id is made from the run before it and the machine's name: two callers that
  both find a connection due submit one job. Nothing is started on rows a device kept from before: the server is
  heard first. A run the source was away for rests some minutes before it is tried again.
- **The address of a followed folder is `okf:resource`.** The graph's contract gives a `$locator` to a
  `Resource` alone, and a folder's node is a `Collection`. The property is held to the same grammar. A node made
  for a source that is not trusted carries `okf:integrity: untrusted`, as nodes of outside content do.
- **The map never keeps a run open.** What the graph refuses is written into the run's result as skipped: the
  files are in the drive by then, and a run that cannot end would start again for ever.
- **What it amends.** D-46 stands: this is no git sync, and nothing here makes a source the store of a drive.
- **Status / owner.** Decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-57 — A node's module picks what stands on it, by its id alone

Owner, 2026-12-23: a module is a node of the graph with `keeper:module`, and it brings its view, its new
action and its settings to that node. graph-modules E03 S1 fixes how the two meet, with Recordings as the
first. How a module is added: [river.md](river.md).

- **Four slots of the shell registry:** `node/view/v1`, `node/create/v1`, `node/settings/v1` and
  `node/open/v1`. The `app` module declares them, since neither the map nor what stands on it is a module of
  the runtime; no agent's surface may ask for one. Only views are mounted so far.
- **The id decides, not the folder.** A fill is called `<module>.view`, `.create`, `.settings` or `.open`, and
  the part before the dot is the node's `keeper:module`. A folder that is only called `recordings` picks
  nothing. So a new module is its fills, their bindings (`src/lib/contributions/nodes.tsx`) and its feed; no
  file of the map is edited.
- **One set of props for all four:** the module, where the fill stands, the nodes that hold its settings, and
  its node in each drive. A view is mounted once for all drives. The settings' nodes are those that lead to
  the module's by `keeper:configures`; the list is empty until a module's settings stand on its node, and is
  there now so that it needs no second version of the slots.
- **A drive gives one node.** Where its graph holds several of one module, that is the first in the map's
  order: two folders of one drive are never one stone (D-47), so only one can be part of the other drives'.
- **A drive that is not shaped yet loses nothing.** Where it has no node of a module, the feature is found as
  before: Recordings by the folder of the drive's `recordings` role. Drives of one domain share a graph; where
  its node is the folder of one, the others keep theirs. The role still says where a recording is written, on a
  shaped drive too, and what the stone says of it leads there.
- **An unknown module is no fault.** A node of a module this keeper has no fill for is a plain list with all its
  properties, as on the web page and in a node's own window, which mount no fill.
- **Read, never written.** Each drive's graph is asked by `graph.find` when the map is opened, which does not
  wait for it, and again when that graph moves; the answers are the window's, while the map is open. No fill
  writes a graph event by being drawn, read or refreshed.
- **Refused:** a kind of node for each module, which the river would not draw and an agent's grant would not
  admit; modules loaded while keeper runs.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-58 — A topic's members are a query on its tag, and a tag holds what lies below it

Owner, 2026-12-23: the wiki's topics are tags of at most three levels, `topic/subtopic/detail`, and the first two are
defined by a collection with `keeper:tag`. Story 8.1 of `epic-graph-topics` (keeper-hq's planning tree) made the two
reads of a device's own rows, `graph.find` and `graph.river`, follow it.

- **A tag asked for takes what lies below it, for every caller.** `product` finds `product/benchmarks` and never
  `products`. The search bar, `graph.search`, a kept search, the command line and MCP all filter through `graph.find`, so
  they change together: a filter that differed between the bar and a topic would give two answers to one question. In
  Cypher a tag stays its exact text, and the notes' own query language is as it was.
- **A topic's members are what it contains and what carries its tag**, or one below it, each once. Its rows, its child
  stones, its counts, its pages, its whole list, the members beside its level and a search under it all go by the same
  members. Neither the topic nor the folder it lies in is a member of it, whatever tags they carry: that folder is the
  way to it, and the map draws it as its parent already. A node that is contained and tagged keeps the place its edge
  gives it in the drive's own order; one that is only tagged has no place there and comes after those that have one.
- **A tagged page stays where it is.** It gets no edge and no second home: its path, and the folder a search shows it in,
  are those of the collection that contains it; only the topic's own list has it under the topic. So a frame has no
  `contains` edge between a topic and a folder that is only tagged.
- **`keeper:tag` is read as every tag is** (trimmed, small letters, no `#`), though the server admits it only in that
  form. One that is no tag, or has more than two levels, makes an ordinary collection, with no error.
- **A search under a stone takes each node once instead of counting levels.** `contains` has no loops, for the server
  refuses them and anything past 64 levels, but tags can make one: a folder may carry the tag of a topic far below it. What
  lies under the stone is read once for the whole search, and each step starts at what the last one reached; SQLite had
  started at every node of the domain, and a search under the root of 3,000 pages took 13 seconds in a test build.
- **Status / owner:** decided and built 2026-12-23; the owner decided the topics, story 8.1 the rest.

## D-59 — In `inbox` an agent may read what its person wrote there, and nothing else

Everything in a drive's inbox was outside content by its folder (D-34), so an agent could not read the note its
own person had just written. Owner, 2026-12-23: agents may read the owner's own notes in `inbox`. graph-modules
E04 S1 fixes the rule in the contract (`syncular/README.md`, *Whose text in `inbox` an agent may read*) and one
function both repositories are held to (`keeper-files-api::outside`). No reader follows it yet.

- **Four conditions, all of them.** A personal domain and its own person; Markdown or plain text; the mark
  `keeper:written` on the file's active node; and every save that ever gave the file bytes that person's own,
  direct. Whatever fails or cannot be read makes the file outside content. A proposal the person approved is
  the proposer's text, and one foreign save counts for good, also when it was taken back.
- **The mark tells a written note from an upload**, which the manifest records alike. Only a person's own direct
  change sets it, in a personal domain its own person's, and only with the node of a note newly made. Nobody
  adds it later, puts it back by undoing its removal, or points a marked node at another file, the person
  included: else an agent, a program or a slip could lay it on what somebody uploaded.
- **The mark is not tied to a version.** So a device takes it away before it puts bytes its editor did not
  write into a marked file, and no build sets a mark, nor does a domain get profile version 4, before every
  keeper of its person does so. A program that writes into the person's own synced folder still acts as that
  person, as in every other folder.
- **A drive's own glob wins, and a zone is never taken away.** `_drive.toml` files keeper wrote name the zones
  themselves; those two globs count as the zone and not as the drive's own word.
- **Seven zones.** To `00-inbox`, `70-comms` and `recordings` come the names of a reshaped drive: `inbox`,
  `messages/chats`, `messages/contacts` and `messages/archive`. A device's own listing goes on marking by the
  path alone, so there everything in `inbox` is marked.
- **What is told of the rest:** an id, a kind and the words `outside content`; not even a title a person gave.
  A folder below `inbox` says no more, since an upload names its folders. A download grant for an agent says
  `outside_content`, and in a zone only a plain `false` clears a file. `Inbox/` is the inbox too, which the
  globs, read literally, would miss.
- **Refused:** a person's own notes in a group's inbox, until a group has a reason; judging a file by its last
  save alone, since what stood in it before may still stand in it.
- **What it amends.** D-34, for the inbox alone. Messages and recordings stay outside content by their folder.

## D-60 — The search leaves out temp and what a person names

Owner, 2026-12-23: `temp` is never indexed or embedded, since heavy and passing things lie there on one
device, and a setting says what else is not embedded. Story 2.9 of `epic-graph-levels` (keeper-hq's
planning tree) built keeper's half; the server's passages, vectors and descriptions follow in 2.10.

- **`temp` and `99-temp` at the top of a drive have nothing made of them**, not even their files' names,
  and neither has a node of the map that is one of their files or folders. The two folders themselves are
  stones and are found by their names. No setting changes that, and a folder called `temp` deeper down is
  like any other.
- **The setting is a document of the drive**, `drive/search.toml`: `[words] exclude`, `[meaning] exclude`
  and `max_mb`. A line is a folder, by its path as the drive compares names, or `tag:` and a tag, in the
  one form keeper gives tags; both stand for all below them. `keeper_settings_api::search` is the one
  reading of it.
- **Left out of the words** is found by its name alone: the title on the map and the file's name. Its
  description, properties and tags go too, since a search for `health` finding all that is tagged so is
  what the line was written against. Left out of the words is left out of the meaning.
- **A tag leaves out what has it**, not what lies in a folder that has it.
- **The drive's own document wins whole** over the general domain's. The window's first change of a drive
  that has none begins with what the general one says, so nothing is let in by surprise. Of the general
  domain nothing else is read, and of any other drive nothing (INV-1).
- **What cannot be followed changes nothing.** An unknown key is refused, as with a connection (D-56): a
  misspelt `exclude` must not look as if it counted. The index then keeps to the last list it went by, and
  keeper changes nothing of such a document, since what it left out would be gone from it.
- **Not known is not "nothing".** A list that has not come to a device yet, the drive's or the general one,
  is waited for: the last one holds, and with none before it nothing is given to a model. A change made
  here counts once the server has taken it, since one it refuses would cost hours of reading for nothing.
- **Taken away at the next pass**, passages, words and vectors, the vectors at once and not after the ten
  minutes a moved file is given; and swept from the disk as what is deleted is. What only lost its meaning
  has it read again from the words that are held, so it comes back also where its bytes are gone.
- **An index made before is brought up**, not made anew: a first build embeds a large drive for hours.
- **Keeper's other index goes by it as well**, `search.db` of a drive's notes, which gives passages to the
  model a person chose. The index of recordings holds their titles, people and tags and none of a drive's
  text, and does not. What reads the drive itself, as `⌘⇧F` does, makes nothing of a file and is not held to it.
- **Who may change it:** the drive's owner, by the contract's rule for shared configuration. No role reaches
  a device, so keeper offers the change in a personal and a group's drive and says what the server
  answered; the general domain's is the operator's. As with a home document, no operation of the catalogue
  writes it: only keeper's own window does.
- **On the map the choice is a chunk of its own**, loaded by the press. The one line of the menu had no room
  in what opening the river loads (10 bytes were left of 120 KB), so Activity's feed comes after the map now,
  as those of People and of the companion do.
- **The rules are in the shared contract too** (`syncular/README.md`, *Settings*, and
  `syncular/search.vectors.json`), so that the server follows the same ones.
- **`max_mb` is 1 to 1,024 and 16 without a document.** keeper reads no text over 2 MiB, so here a smaller
  number alone changes anything; it is for what a model of media will read.
- **Status / owner:** decided and built 2026-12-23; the owner decided `temp` and the setting, this story
  what is left of a file and what a broken document does.

## D-61 — A drive's rows name its recordings, and the index says what this disk knows of them

graph-modules E03 S2: the Recordings stone lists every recording of every drive, wherever its files are.

- **Two sources, each for what it knows.** The index (`archive.db`) knows the recordings on this disk: title,
  length, transcript, what plays. A drive's rows (`keeper_files::recordings`) name every folder with a
  `manifest.json` below the drive's recordings folder, before a byte of it is here. A recording both know is one,
  matched by its drive and its folder in it, and the index's words win; where its files are, the rows' read says.
- **What the rows cannot say is not guessed.** The manifest is not fetched to be read, so such a recording has the
  time and the title its folder's name gives, its size, and no length. The name has no zone: it is read on this
  device's clock. A name that says no time is shown as it is and stands where its manifest last changed.
- **"Here" is asked of the disk**, not of the record of what was fetched: a recording is here when all its sound and
  pictures lie in the drive's folder. Otherwise it is on the server, whatever the index still says of playing it.
- **Which folder:** that of the module's node, else of the `recordings` role (D-57). A domain is read by itself, and
  its answer holds nothing of another. One that cannot be read, or whose rows have not all arrived, is named, and the
  others are listed.
- **Read again while somebody looks**, once a minute, and sooner where a drive could not be read: rows that arrive
  send the window no event of their own. The index is not searched again for that; it says when it moved.
- **Where the two disagree the index is behind**, or a recording is not sent yet: a folder renamed or removed on
  another device, or fetched here, moves the index only at its next pass. So the window asks for that pass
  (`recordings_reconcile_now`), once for each such recording.
- **keeperd answers the same command**, since in daemon mode the window holds no replica.
- **Refused:** rows written into the index, which would then list what this disk does not have in the Recordings
  view, its search and the removal; a manifest fetched for its title, which is one request a recording.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-62 — The calendar is read from files of a drive, and its days are joined in the window

Owner, 2026-12-23: private and company calendars stand on one stone of the map, and keeper gets no client of a
calendar service. graph-modules E10 S1 fixes the file and how it is shown: [calendar.md](calendar.md).

- **An agenda is a file**, one a calendar and month, `keeper.agenda.v1`. keeper owns the format and writes none; a
  connection (D-56) brings them. No table of the server's schema was added for it, and an event is no node of the graph.
- **One operation, one drive.** `calendar.days` reads the agendas of the domain it is asked about, from the drive a
  connection's folder is in: the only one, or `main`. The window asks every drive for the same days and joins the
  answers, as the map does it (D-47), so nothing that a program can ask sees two domains.
- **Rust puts events on days.** The window computes no date: the answer names today, when it ends, and the ranges before,
  after and around the days shown. A month of an agenda is the calendar's own time zone's, so the months within two days of
  a range are read with it.
- **The stone lists the days.** A module's view is data (D-57), so a week is the map's own list of seven days with their
  events under them, and not a grid. Nothing under `src/components/graph-journey/` was changed for it. The view is
  `src/lib/places/calendar.tsx`, like every feed: a feature's components may not import the map's types.
- **A cancelled event says so in words.** It is left out unless a node of the drive's graph has its address as `$locator`;
  then its row says *Cancelled* before the time. The map's rows have no struck-through text, and a word is heard as well.
- **How old a calendar is** comes from the rows of its connection's runs on this device, by the rule `connections ls` has,
  and only while the server is heard and every page of runs that decides it has arrived. Until graph-modules 11.5 joins
  documents and runs in one view model, `keeper-daemon` reads them for this alone.
- **What is not known is not called nothing.** A drive whose rows have not arrived gives no answer rather than no events, and
  a file that is not read is named. The window asks again after five minutes, or after one while a drive gave no answer or a
  calendar is late.
- **What a file says is other people's words:** a title is one line of text without letters that nobody sees or that turn
  others around, only an `https` address is a link, and the operation tells an agent that it reads data. The people
  invited are not in its answer.
- **Not on a phone, nor in `keeper-cli serve`:** the module is composed where the drives' modules are, in the desktop app
  and `keeperd`.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-63 — One topic is one stone of every drive, and its list stands by module

Owner, 2026-12-23: a topic gathers pages, files, recordings and tasks of every drive, and one stone shows them by kind.
Story 8.2 of `epic-graph-topics` (keeper-hq's planning tree) made the map do it.

- **Two topics are one by their tag.** Collections of one `keeper:tag` at one place in several drives are one stone, under
  the title the first of the drives gives it and with the lowest of their numbers, as modules are (D-54). A module decides
  first, then the tag, then the name: two modules are never one, nor are two topics, whatever they are called; a folder
  that is neither still joins the one that has its name. No operation sees two domains: the window lays the drives'
  answers side by side (D-47).
- **What a topic only tags is, under the topic, the stone it is where it lies.** Two such folders of one name are one under the topic only if
  they are one stone in their own place, for that is where a press leads. The window reads their way there when two drives
  have one alike, and else asks nothing.
- **The answers say what the window needs.** A node says the tag it defines (`tag`). A row of `graph.river`, and a hit
  where `graph.find` lists a topic, say the module they lie in (`module`: the nearest collection above by `contains` that
  has a `keeper:module`, as a node, so its title and number come with it). A child stone and a hit of a topic's list say
  when they are there by their tag alone (`tagged`); the map then draws no line, for no edge exists. Nothing that was in
  an answer went, and no order changed.
- **The groups are the window's.** They stand by their modules' numbers, lower first, then by title; one without a number
  comes after those, and `Elsewhere`, what lies in no module, last. A module inside another counts by its own number. A
  group is called as the first of the drives with something in it calls its module. Every group has its name, also when it
  is the only one. Inside, the rows keep the list's order.
- **A topic's list is read whole before it is shown**, up to 1,000 rows, because a later page may bring rows of a group
  further up. Past that it grows as it is scrolled.
- **Refused:** ordering `graph.find` by module, which would change the order for every caller, and which two drives that
  number their modules differently could not agree on; and groups on the small stones, which name three things.
- **Status / owner:** decided and built 2026-12-23; the owner decided one stone and its kinds, story 8.2 the rest.

## D-64 — What a person makes waits in `inbox/new`, and the mark on a note is held to its bytes

D-59 says what the mark `keeper:written` means and which rules every device keeps to. graph-modules E04 S3 makes
keeper set it, so an agent will believe it. What is new on the map waits in `inbox/new` of a drive that has one,
tied to the place it was made on by `keeper:target`; `Put it there now` skips the wait for that one item.

- **Only the map's own `New file` sets it**, in `graph.edit`'s `add_entry`, and Rust decides: the caller is
  keeper's window, the domain is the person's own (by the kept accounts view and its directory) or shared, it
  declares the name, the file is Markdown or plain text, and its first and only bytes are the ones the editor
  wrote, so that undoing a later save never brings others back under the mark. Any doubt leaves the mark out. For the
  command line and the socket `graph.apply`, `graph.enqueue`, `graph.propose` and `graph.edit` refuse it, named or
  not, also an edit that only brings an archived marked node back. A reversal is the server's to judge (D-59).
- **A put says whether keeper's editor wrote its bytes**, and one that does not say so, an older keeper's in the
  queue too, takes the mark away first (`keeper_ports::written`). It asks the server, not this device's rows,
  which may be behind. Until the mark is gone nothing is uploaded; the put waits in the queue and asks again at
  each attempt, so the order holds when keeper stops in between. When the bytes are there it asks once more, for a
  node another device made meanwhile, and the put is not let go of before that is answered. A server's own error is
  no answer, and a refusal keeps the person's bytes in the queue. Rows that say no such name is declared are believed
  only of a graph that is here whole.
- **An approved proposal takes no mark.** Its bytes are the proposer's by its event, and one such save makes the file
  outside content for good, whatever the mark says.
- **A queued mark carries the content it was made over** (`graph_written` in the graph's queue file, version 4).
  It is struck before the send when the file holds something else, the edit waits while that cannot be said, and
  the file is looked at again when the node has arrived, by the next run of keeper if this one ended.
- **A synced folder counts as bytes from elsewhere.** D-59 lets a program that writes there act as the person; the
  write-back is stricter and takes the mark, because an agent on the same computer writes there too. The notes
  editor writes there as well, so it notes what it wrote over what in the folder's `.keeper-sync/written`; an
  unbroken line from the drive's bytes to the file's keeps the mark. Whoever forges such a note acts as the
  person, as D-59 has it. The cost: a marked note edited in another editor is outside content from then on.
- **Where nobody can take a mark away, a marked note takes no other bytes.** That is a phone, which has no graph
  queue, and any opener of a drive that was not given the port.
- **Not ready is read from the replica:** no collection with `keeper:module` `inbox` whose folder holds `new`, or no
  declared `keeper:target`. Then everything is made in its place, as before. A drive's top, the domain's own
  collection and the inbox itself are no place to be meant for.
- **Refused:** marking a note made in the notes view or by quick capture, whose node the import makes (E04-REQ-23);
  putting the mark back after an undo; trusting the file's last save.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative, story E04 S3.

## D-65 — A module's new action is data its view puts on the stone, and a stone records into its own drives

graph-modules E03 S3: the start of a recording left the Recordings feed for a fill of its own, `recordings.create`.

- **A fill of `node/create/v1` draws nothing.** It says its act, why that is off and what it asks first
  (`giveCreate`), and the module's view puts that into its `PlaceVm`. So the map learns no second kind of place, and
  `node/create/v1` is mounted beside each view with the same props. A module with a new action and no view shows none.
- **Its code comes once the map has drawn** (`laterCreate`). Until then the act stands on the stone, off, with a
  sentence; where the code did not come it offers to try again.
- **A stone offers its own drives and no other:** those with a node of the module, and those it has by their
  recordings folder. While no drive has such a node it offers every drive this device can record into, as before.
  A drive that keeps recordings at its very top has no stone of them, so once another drive has a node it needs one
  too to be recorded into from here.
- **A drive that can take none is listed, off, with its reason:** Rust's own word where the drive can only be read,
  else that it keeps no files on this device, has no recordings folder here, cannot be written or was not found.
  What this device can record is asked again when the drives change, so no reason outlives its cause.
- **The drive recorded into last is chosen only where it stands on the stone**, else the stone's first. What is
  chosen, by keeper or by the person, is never swapped for another drive: if it goes away while the question is open,
  Start is off until they choose again.
- **No microphone** turns the act off, unless the computer's own sound can be recorded: then Start waits for that choice.
- **Refused:** a drive of the device that is not on the stone, offered "because it could"; the start in the view with
  only its data moved, which would keep every later module's action in the map's opening code.

## D-66 — A recording another program made is a folder with its `recording.json`

graph-modules E13 S1: a recording made outside keeper stands among keeper's own. The format is open and is described in
[recording.md](recording.md), *A recording made by another program*.

- **One kind of session.** `SessionManifest::load` answers a session for a folder with a `manifest.json` and, where
  there is none, for one with a `recording.json` (`recording::outside`). So the index, the search, the player, a note's
  block and the removal have one path. A folder with a manifest never comes to the second rule, also when its manifest
  is broken.
- **The format is one module for both readers**, `keeper_files_api::recording`: the index reads folders on this disk,
  the Recordings stone the drives' rows (D-61), and `keeper-files` may not link `keeper-core`.
- **Its id is `outside.<source>.<source_id>`**, in which only letters, digits, `-` and `_` stand as they are. So two
  pairs never share one, none can be an id of keeper's own or of a session named by its path, and a player's address
  can carry it.
- **Which of two folders counts:** the higher revision, then the document that changed last, then the path that sorts
  first, within one recordings folder and between two. The stone matches the index by the id, so that both sides
  may hold another of the two folders.
- **What the stone reads.** A `recording.json` that is on this device is opened, unlike a manifest (D-61), since a folder's
  name is a label here. Until it is here the recording is listed under its folder's name, with no time.
- **A document the index does not know, or knows in another revision, brings the index up** (`recordings_reconcile_now`),
  once for each, also before the audio is here.
- **A device keeps the document wherever it keeps the manifests.** A pin rule that ends in `**/manifest.json` also keeps
  `**/recording.json`. It holds for devices that were set up before, whose rules a new default would not reach, and a
  person's rules stay as they wrote them.
- **Audio that is not in the folder is on the server** in a drive, and the row says so. In a plain folder there is no
  server, so that is no recording. The index cannot ask the drive while it reads the folders: a document whose audio
  the drive has lost too stays in the Recordings view, while the stone, which has the rows, leaves it out.
- **It is not removed where its audio is not.** A deletion takes from the drive only what was on this disk, so the
  audio would stay there with nothing to name it.
- **A document that is no JSON tells nothing**, so no row is forgotten because of it. A whole one of another `schema` is
  no recording.
- **keeper writes only a title into the document.** Participants, a note and tags are refused rather than lost, as the
  format has no place for them.
- **Not here:** transcribing it on arrival (E13 S2). Until then such a recording is not offered for transcription.

## D-67 — A page is read by the OKF version its drive declares, and 0.3 is the newest

OKF 0.3 was released on 2026-11-18. keeper had two readers for 0.2, one for the import and the map
(`keeper-ported::okf`) and one for notes (`keeper-core::notes::okf`). graph-modules E06 S1 brings both to 0.3; the
rules are in `syncular/README.md` (*What a page says*) and `syncular/okf-format.vectors.json` holds both readers.

- **The drive says which rules hold, not the page.** `okf_version` in `.okf/config.yaml`, else in the `index.md` at
  its root. The format knows only the index; the config comes first because the index is written from it, and no
  program of keeper writes one. A drive that declares none is read as one of 0.2, so its paths, tags and words mean
  what they meant until it declares 0.3. A version nobody can place is read by the newest rules.
- **What moves on every drive** is what the format never let mean anything else: an empty `status:` is no status, no
  longer the word `None`; one source written without its list is a source; and a path field of a drive before 0.3 that
  names no file beside its page may name one from the root.
- **One text of rules, two ways to the bytes.** What a word, a date, a check or a path means is one function for both.
  The notes' reader keeps its own scan, which reads a block YAML refuses; before 0.3 the scan's answer comes first, as
  ever, and from 0.3 on YAML's.
- **A check holds until the text changes.** What a model is told of a note (`okf_facts`) counts and names only who
  checked the present text: not before `generated.at`, and at a time the check names. This is so for 0.2 too, as the
  format asks, since trust can only go down. The panel that promotes a note still lists everybody who ever checked it.
- **A name is used only where the domain has it.** `okf:superseded_by`, `okf:stale_after` and `okf:resource` are profile
  version 5. The map reads the names from the domain's root; without them these keys stay where they were.
- **`okf:resource` takes only what a `$locator` admits**, and the server is to refuse the rest. An address with a
  password in it, or in a scheme the grammar lacks (`http`), stays in `okf:extra`, where it was.
- **Kept beside the format:** a bare text among the `sources` is read as its entry's `resource`. And `user:` stays a
  person in a drive before 0.3 and where the version is not known, as in what a model is told; from 0.3 on only
  `human:` is one.

- **Not here:** transcribing it on arrival (E13 S2, D-73).
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-68 — Source code is found by its words, in a table of its own and up to 1 GB a computer

D-48 left source code out "for now", and AD-15 of the graph's modules asks for it by its words. Story 11.6 of
`epic-connection-github` (keeper-hq's planning tree) built it, for repositories that a connection (D-56) brings into a
drive: some 77 of them, 640 MB together.

- **What source code is** one table in `kind.rs` says, by extension or whole name, and the settings of a project (TOML,
  YAML, JSON) stand in it: a project is asked for what it depends on as often as for a function. An `.env` does not, as
  it holds passwords. At most 1 MiB, and UTF-8.
- **What a tool wrote is found by its name:** lock files, minified files by their name or their long lines, and source
  files in a folder called `vendor`. Notes in such a folder are read as before, since a person may call one so.
- **Words are cut at a capital too,** as they already are at an underscore: beside `parsedate` stand `parse` and `date`.
  The query is not cut: `parseDate` finds what is called so, not all that has both words. Notes are not cut so.
- **No vectors.** Nothing of it is given to the model, whatever `drive/search.toml` says. The Markdown of a project is
  notes, and is embedded unless the drive's list says otherwise.
- **Notes are found as if there were none of it.** A hundred times the words of the notes would change how those are
  ranked: `bm25()` hangs on how often a word is in all the rest, a file with every word of a question leaves out what
  lacks one, and an answer has a thousand places. So the words of source code are in a table of their own, no file of it
  leaves out a note, and what is found by its text alone has the places the notes leave and stands after them at one
  score. The passages are seven times as long as a note's, and beginnings are kept of no word: a common word is in fewer
  rows, and the index is a fifth smaller. So a beginning counts from four letters on, and other forms of a word (D-48's
  `best`) are not looked for in code.
- **A computer fetches it, after the notes.** The process that keeps the index asks for source files where it asks for
  notes, and they have their turn when no note waits; none is asked for before the drive's list has come, which may
  leave it out. That 1 GB of the disk is free is asked before every file, since a round may bring as much. A phone does
  not link the index. `keeper-cli serve` keeps one and fetches notes alone.
- **At most 1 GB a computer,** counted as the files' own bytes over all its drives. Of a drive with more than there is
  room for, the files changed last are held, and the rest is found by name and not fetched. A drive that has room keeps
  it until it needs less. One drive's index tells another's only how many bytes it holds (INV-1).
- **The switch is the drive's list** (D-60): `files/code` under `[words] exclude`. The story had a device setting of its
  own before D-60 was built; there is no second one. So it holds for the drive on every device, not for one computer,
  and for all that is in the folder, the notes of a project too. What waited to be fetched is let go. The index's file
  gives the disk back what it does not need any more, once that is 64 MB and a third of it; less is written over by what
  comes next. The fetched files stay in the file cache, whose ceiling is as it was.
- **An index made before is brought up,** not made anew: source code is read once more, and of the notes nothing.
- **Measured** on an invented tree of that size: [search.md](search.md#source-code).
- **Status / owner:** decided and built 2026-12-23; the owner decided words without vectors and the 1 GB, story 11.6 the
  rest.

## D-69 — An event has a node once something is tied to it, and a tie is one change every device makes alike

AD-13 of graph-modules, 2026-12-23: a day leads to its journal page and an event to what came of it, and events are no
nodes of the graph. E10 S3 fixes what a tie is and who makes one: [calendar.md](calendar.md).

- **One operation of the graph for it.** `keeper-graph` plans a tie as it plans an edit (`ui::ties`): the event's node when it
  has none, the recording's when it has none, and the relation, in one change over what waits. `calendar.tie` is the way to it;
  nothing was added to `graph.edit`, and no name to the profile: the relation is `okf:links_to`, the start stands where the
  map reads a node's date (`okf:extra.date`), and a relation the rule by time made says so in `okf:predicate`.
- **Ids are derived, and a conflict is planned again.** The server refuses a node that is there, so the slower of two devices
  gets a conflict. For an ordinary edit its person makes it again; a tie holds nothing to decide again, so what is left of it
  is planned over what the server has then and sent under a new id, before the conflict is let go of. A change that also edits
  something that was changed elsewhere stays a conflict.
- **The relation says that a tie was taken away.** An archived relation of the rule is in the graph of every device, so the
  rule finds it, also on a device that was never asked or that forgot. A person's tie is another relation between the same
  two, so they may tie them again; where there is one, or was, the rule makes none. What a device remembers of its
  recordings (`<replica>.recordings.json`: when each was made, and that the rule was asked) only spares it to ask again.
- **The rule is a pure function** of one drive's recordings and events (`keeper_calendar::ties::fit`), and asking it is an
  operation of its own, `calendar.tie_by_time`. The app's window asks as it opens and every five minutes. No feed of the map
  does, since E03-REQ-07 lets what is drawn, read or refreshed write no graph event, nor does the window ask because the
  recordings were read anew, which the map may have asked for. The feeds read `calendar.meetings`, which offers what is not
  tied yet, and read it again when something was. The rule waits while an agenda could not be read: the one event it knows
  of may not be the only one. The manifest, or another program's `recording.json` (D-66), is read for the times, which the
  rows do not say (D-61): one small file for each recording, once.
- **What D-66 says of a recording holds for its ties.** Its document is read by the same rule, and which of two folders
  counts is asked of the drive's list and not decided again. A time nobody vouches for is offered. The two folders share
  what was said of them, so a tie by time moves to the folder that counts, and is never made again where it was taken away.
- **What is left of a tie goes the way of every edit** (D-64). It is kept in the same queue and looked at like the rest before
  it is sent, in the same pass, because it may hold a marked note that was begun with it. An event's node that a waiting edit
  would make goes with its last tie, so an edit taken back leaves none (D-71). The page of a day is written from a template,
  so it takes no mark.
- **Only a person changes something.** What ties, takes away and writes has the effect `decide`, so no program reaches it;
  `calendar.event`, `calendar.meetings` and `calendar.page` are reads.
- **An event stands on the calendar's own stone**, in the place of its days, and a day with its journal among its rows. Both are
  data in `src/lib/places` (D-57, D-62), so there is no `src/components/calendar`. For the way from a recording a row may lead
  to a feature's own stone and say first what it should show.
- **The journal's page is found by what it says, not by where it lies**, and written where *Today's journal* writes, so that
  both lead to one page. It is written through the drive's files, not into a vault's folder, so a drive that is only on the
  server has a journal too; offline it is not written. Of two devices the first one's page is the page: the other's is never
  put over it, and is removed again when the server kept it beside it, since it says no more than the template.
- **Refused:** a tie for each time an event is opened; an id minted for each device and nodes merged later; the rule asked
  by whatever lists the recordings, which would make showing them a change of the graph; the rule asked by the server, which
  reads no agenda; matching events by their title; offering what lies in another drive of the domain.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-70 — A module's settings are rows of data on its stone, each with whose value it is

graph-modules E03 S4: the settings of recordings stand on the Recordings stone, and the next module's on its own.

- **The fill of `node/settings/v1` says rows, and the map draws them:** a name, the value, what changes it (a choice, a
  number, a switch, or nothing), whose value it is, and why it cannot be changed here. The view puts one act, `Settings`, on
  the stone; opened, they have the stone to themselves until `Done`.
- **Everything comes with that press:** the fill's code, the values, the list of settings files and the nodes that lead to
  the module by `keeper:configures`. It is read again each time they are opened, so no value stands with an old layer; only
  the sound is what this launch goes by, as in the Recording view. The map's opening code gains the act alone.
- **A change writes a setting and never the graph**, through the store that keeper's own Settings write with. So both show
  one value, and what keeper refuses leaves the old one, with the reason on its row.
- **Whose value it is, is said in words.** A key among the overrides of `config_layers` is its file's, in the file's own
  sentence, and its control is off: a change would be kept and not count. Settings only marks such a control, because there a
  value may be set for the day the file lets go. Any other value is `keeper's own`, or the person's: `all your devices` while they
  are signed in to an account, which carries these four settings to every device (the owner's word, 2026-12-23), else `this
  device`. A drive's folder is this device's alone.
- **A switch takes one change at a time, and the numbers are written one after the other**, since their store writes them
  together. A refusal that comes once the settings are closed is said as a notice.
- **"Set here" means another value than keeper starts with.** The window is not told whether a key is stored, so one set by
  hand to keeper's own value reads `keeper's own`. Where the list of files could not be read, the layer is `not known`.
- **A layer is words** (`setting-layer.ts`), so a drive's shared document can be one without a new tier.
- **A drive's folder is shown and not changed here:** it is one of the drive's roles, which Files sets together.
- **What nothing here follows is not shown:** the sound of a screen recording where the screen cannot be recorded, the
  transcript where nothing transcribes, the parts where nothing records. What the search leaves out has its own way from a stone's menu (D-60) and gets no
  second one.
- **Refused:** the settings' nodes looked for with the module's, which is a read of every drive at each opening of the map
  for what few open; and the values kept as properties of the settings node, which would be graph events.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-71 — A person makes a topic and moves a page by its tag, each as one change with one way back

Owner, 2026-12-23: the wiki's topics are tags a collection defines (D-58), and one topic is one stone (D-63). Story 8.3 of
`epic-graph-topics` (keeper-hq's planning tree) gives the person the two acts on them. Both are kinds of `graph.edit`, kept
in the domain's own queue like every edit, so both work offline.

- **`add_topic` makes one collection and the one edge that holds it**, in the collection with `keeper:module` `wiki` or in a
  topic of one level. Its tag is typed, or its parent's with the name below it, and always exactly one level below its
  parent's. Refused: a third level, with the sentence that this is a plain tag; a tag a topic of the domain has already, by
  that topic's name, one that still waits to be sent included; any other place.
- **`move_topic` replaces one tag by one.** `from` goes; where the page has only a tag below it, that one goes; where it
  has several below it, keeper asks for the one. `to` must be a topic's tag, or lie below one. So a page leaves the topic it
  is moved from and no other, and the same edit the other way round brings back exactly the tag it had, also one no topic
  defines (`study/languages/polish`).
- **No file, folder or edge changes with it.** A page that lies in a topic's own folder stays on that stone, and the act says
  so; one that is there by its folder alone has no tag to move, and the act is off with that reason. What a document says of
  its own tags stays as it is and may still name the old one: the map goes by the graph, and the act says it once.
- **The way back is one press on the line above the map**: the reverse `move_topic`, or `archive_node` of the new topic. An
  edit that undoes one never sent leaves nothing to send. The queue then withdraws that one and keeps no new change
  (`Planned::takes_back`); whatever else waited in the same change stays. The answer is `ok` without `kept`, as for an edit
  the graph says already. So `archive_node` of a node that only waits here takes it back too, where it used to be refused; not
  while something made inside it waits as well, which would be left in no collection.
- **Both need profile version 3.** Rust refuses them below it, and the menu shows them off with the version the drive has.
- **A menu asks what it needs to know when it is opened.** Whether a row is a page of a topic, and what profile its drive has,
  is in no frame of the map. So the two acts come into an open menu a moment later (`kind: "later"`), last of all and into
  room kept for them, for nothing already there to move under the pointer. An entry that is off says why under its name, and
  keys reach it. A drive that cannot be read is named with that reason, and the others keep the act.
- **What waits is not hidden from the next act.** `graph.view_node` says which of a node's tags an edit still waiting takes
  away (`tags_removing`), so a page moved offline is in its new topic for the next menu, though the map draws only what the
  server took. While a move is being sent, another of the same page is refused with that reason. The dialog offers a topic
  made offline only once it was sent; Rust would take it.
- **Ten topics of one level are advice**, said when an eleventh is made, and never a refusal.
- **Refused:** a third operation for undo, or the server's `graph.reverse`, which works only online and is no window's to
  call; dropping every tag a page has below the topic it leaves, which one edit could not bring back; and the topics' tags in
  every answer of `graph.river`, for a menu few people open.
- **Status / owner:** decided and built 2026-12-23; the owner decided the topics, story 8.3 the rest.

## D-72 — A stone says what it is, and an opened one what is in it

The map shows level 0 and level 1 of the graph (graph-modules, story 2.4 of `epic-graph-levels`); a file's own content,
level 2, is what the viewer always showed.

- **The frame says it.** `graph.river` gives every stone its `sentence` (level 0) and the current stone its `overview`
  (level 1), read as `graph.level` reads them. So a text is there with its stone and never comes after it. A level
  nobody wrote is absent: the map leaves no place for it, and does not say that it is missing.
- **On a stone** the sentence stands where the names or the count of what it holds stood. A stone set to list records
  keeps its row, and the parent its count. It has two lines, or one where the rock is low, and ends in an ellipsis; the
  whole is there on hover and for a screen reader. A result of the search, a place and a folder that a stone's filter
  finds beyond its bank show what they showed.
- **On the opened stone** the overview stands under the name, three lines of it, fewer on a low map, and unfolds in place
  when something is cut. A stone without an overview goes on saying its sentence there: it says what the stone is, and
  is no overview. A module has none, whatever is stored on it: the sentences on its bank are its overview (AD-4). While
  the stone is filtered, its results have that room.
- **What a model wrote is marked** before the text, where no cut takes the mark away, and one that is out of date says so
  in words. The mark tells in full whether it still fits and whether it was made from a conversation. The Inspector marks
  the description the same way. `generated::read_node` alone decides, as everywhere.
- **A map that is open learns that a text went out of date.** That takes a commit of a file alone, which touches no graph
  row; `graph.watch` names the nodes whose texts were made from that file. No other file is a tick.
- **In several drives** a stone says the sentence of the first drive that has one, as its title is the first drive's. The
  opened stone unfolds to every drive's overview, each under its drive's name. `All drives` is no node and says nothing.
  The stone of a drive whose root only holds the drive's own folder says that folder's sentence.
- **Written as it is.** An overview is plain text on the map: no Markdown is drawn, and no link in it is one.
- **Refused:** asking `graph.level` for each stone, which would bring the texts after the stones; a line that says a text
  is missing; and a second line on the rows of an opened stone, whose files say more by their names and dates.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner asked for a minimal
  interface, story 2.4 decided the rest.

- **Amended 2026-12-23 by D-78:** what `activity` and `settings` say at each level is made when `graph.level` reads
  them, and no frame says it. Their stones say what is stored on them until their feeds stand there (epic graph-activity).
  Since D-82 the feed of Activity stands there, under what a person wrote on the node.

## D-73 — What another program recorded is transcribed by itself, on one Mac of the person's

graph-modules E13 S2: a recording from elsewhere (D-66) is transcribed once it is in the drive, on the owner's own
Mac with the engine it has (D-29). The rule is `keeper_core::transcription::arrivals`; the shell reads, fetches and
starts the job. What a person sees of it is in [transcription.md](transcription.md), *Recordings that arrive*.

- **Which Mac is a word in each device's own record of the drive's roles**, `roles:drive:files:<server>/<domain>/<drive>`
  in the person's settings: `{"transcribes", "at_ms"}`. Only the device writes its own, all of the person's devices read
  all of them, and the newest counts. A *no* is written too, not a record removed: else turning one Mac off would
  hand the drive back to the one that had it before. A word is always newer than those before it, whichever clock is
  ahead. The server needs no change.
- **Only the drives of the person's own domain.** No record exists that two people's devices both read and each may
  write, so two people could both turn it on for a drive they share, and each transcript would be a conflict of the
  other. Refused: letting them, and trusting the transcript's own arrival to stop the second.
- **The sync that brings a device's other roles into line leaves this word.** It removes what is not gathered from
  the device, and this is not.
- **What is due is asked of the drive's rows and not of the index:** the rows know of a transcript made on another
  device and of audio that is still on the server.
- **A recording with a transcript is never due again,** also in a new revision: what a person may have corrected is
  not written over unasked. A source that raises a revision before there is a transcript has the newest heard; one that
  writes another audio while it is heard has that try thrown away.
- **Two failures, and a person.** What keeper did not outlive is a failure, what gave way is none, and neither is a
  server that is away. It is counted on this Mac in a file beside its other data: no setting, and nobody else's.
- **Who removes the transcript of a recording its source took back:** the Mac that wrote it, which kept what it wrote
  (`sha256` of each file). It goes when the rows and the disk show nothing else in the folder and both files have those
  very bytes. The source cannot tell keeper's text from a person's correction of it, and another device cannot either.
  Refused: a mark in the transcript that says who wrote it, which would outlive the correction.
- **Its speakers are named from its own domain's voices only** (INV-1), and a person who names one in the transcript
  teaches only those. For keeper's own recordings and for a file a person picks, the first drive that keeps voices still
  serves where their own has none, as before.
- **Before it writes, a job asks once more who transcribes for the drive.** Another Mac chosen meanwhile has begun the
  same recording by then, and one transcript would be the conflict of the other.
- **Any job a person starts goes first,** and a recording a person removes is let go of. A step of the engine cannot be
  cut short, so this happens at the end of one.
- **It can be transcribed by hand now** wherever a session can: Recordings, Files, a note's block. Heard by hand or by
  itself, it is one file, its tracks mixed, and dated by `recorded_at`.
- **Not here:** the phone, Linux and Windows, which have no engine, and Ogg Opus, which the engine cannot read.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-74 — Filing moves the file, then the map follows what the drive says, and the mark is no part of it

An item in `inbox` gets its place by one press and can be put back (graph-modules E04 S4). A move of a file and a
change of the graph are two steps on two servers' tables, so what holds between them had to be decided, and what the
two marks of an item become: `okf:integrity`, which says that it is outside content, and `keeper:written`, which says
that it is its person's own text (D-59, D-64).

- **The file goes first, and the map is told only that it did.** `graph.edit`'s `file_entry` names the entry and the
  folder it was moved into. Where that is, what the folder holds and what the text says is read from the drive's own
  rows and bytes, never from the caller. It waits until this device knows of the move; a change planned on where the
  file lay would do nothing and call that right.
- **One change:** its node is held by the folder it lies in, with the order key a move or the import gives, and every
  `keeper:target` edge is archived, whichever place was picked.
- **Filing has no word in `keeper:written`.** It neither sets the mark nor takes it away. The mark speaks of bytes, and a
  move changes none; what changes them takes it away first, in every folder (D-64). Taking it away here could not be
  undone, since `okf::admits_mark` lets nobody put it back, and a note taken back into the inbox would be lost to its
  person's agents. So an undo leaves the mark as it finds it: there if it was never taken away, gone if other bytes came
  meanwhile. The module refuses a filing or an undo whose change would set it by the contract's rule, also to keeper's own window.
- **The mark of outside content follows the folder.** It goes, and the text is read, only in a folder that is no zone:
  none of the zones every drive has, by the names' fold; none the drive's own `_drive.toml` lists, looked for where the
  import does, at the top or in a folder directly below; and none whose node the map itself marks, as an untrusted
  connection's folder is. Where the drive's list cannot be read, or there are two, the item stays marked, the person is
  told, and `Read it again` asks once more.
- **A person's words stay.** The title gives way only where it is the import's `outside content` or the file's name,
  its name before filing included. A description or property stays where the node has one; the text's tags come beside
  the person's.
- **An undo is another change, not a reversal.** The answer of `file_entry` carries what it changed; keeper's window
  keeps that until it closes and hands it to `unfile_entry`, which takes up the archived edges again and removes what
  the node still holds of the text, from filing or a save since. What a person wrote in between stays, which a reversal
  of the event could not do. The file's bytes are touched by neither. Where the record is lost, all goes that the text
  says too, a word a person had given alike among it: in the inbox the text has no say. A node that still carries the
  mark never took a word of the text, so nothing is taken from it.
- **What was never sent leaves nothing to send** (D-71). An undo of a filing that still waits only withdraws it, with what
  else waited for the item left as it was; so does a filing that joins an undo that still waits. What such a change would
  say of the node that the server's row says already is left out first, or there would always be something left.
- **The text is read by its drive's OKF version** and with the names its domain has (D-67), and undone by the same. A link
  that is there is not made twice.
- **A tie of the calendar is no part of it** (D-69). It is the event's relation to the item, not one the text gives, so
  neither act touches it, and a filing is an edit while a tie never is.
- **Stopped between the steps, each half is found and offered.** keeper compares the lists of the drive with those of
  the map. After filing's move the item lies in its place and its node is still marked and says nothing: it is trusted
  no more than before. After an undo's move it lies in `inbox` while its node still stands in the place, unmarked and with
  the words of the text. Whoever goes by the path (D-59: the walk, the context, a download) takes it for outside
  content all the same, and `keeper:written` is as it was; keeper's own search and map go by neither, before filing or
  after. `Let the map follow` finishes either half. It is a press, since keeper changes no map unasked.
- **Not accepted is not lost.** Out of reach, the change waits in the queue, and a stone that finds it refused later
  offers it again. While the server is there, what else waits is sent first and by itself: joined with a filing, an
  earlier word of the person would be refused with it. Where another edit was first, the filing alone is planned again
  over that one, in four tries at most. What the server refuses for good is said.
- **Known limits.** A filed folder's own node is cleared; of what lies in it the import clears only the marks it set
  itself. An item keeper never saw filed, and one whose window closed, has no `Undo`.
- **Refused:** the graph first and the file after it, since a move the drive refuses would have to be taken back;
  finishing a cut filing unasked; filing across drives (INV-1).
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative, story E04 S4.

## D-75 — A note's title, tags and dates are its node's, and its file says the rest

graph-modules E06 S3 turns the direction round for four fields of a note in a drive: title, description, tags and
dates are set on its node and read from it. Everything else a note's frontmatter holds stays in the file.

- **The index lays the map over the file.** The shell reads what the nodes say of a vault's files (`graph.notes`) and
  hands it to `keeper-core` as plain values (`IndexEntry::under`), so the list, `tag:`, `date:`, `text:`, the sort,
  links and the search follow at once. The cache keeps what each file alone says. `keeper-core` knows no graph.
- **One edit is one change** (`graph.edit`'s `set_fields`), whatever it sets, and no file is written. It is planned
  over the edits that wait, so what is taken back before it was sent leaves nothing to send (D-71). A tag set in the
  panel and one a move of topics sets are the same.
- **A new note is its text.** Its title and tags are kept on this device until the drive has its entry, then one
  `add_entry` makes its node with them (`said`), also in `inbox`, where the text says nothing of itself. A page nobody
  has written in has no node. `keeper:written` is not set here, as D-64 has it. Where the import or another device
  made the node first, it is told the same, but for a title or a description somebody gave it since.
- **A path is no proof.** Two devices can make the same page while one is offline, and the drive then moves one of the
  two files aside as a conflict copy. What was said of a new note goes with its file, never to the node of the other;
  and a new note takes no name the drive still has.
- **What only a file holds is in the file**, also of a new note: a pin or an archive mark a space asks for, and a
  template's own keys (`status`, …). Those alone bring a block. The template it came from and that it was captured
  would bring one to nearly every note, so they are in the node's `okf:extra.keeper`, where the import puts them.
- **A bare note goes by its entry's id.** It is made and opened before there is one, so it has an id of its own at
  first; that one goes on finding it, and is its id while an editor holds the note by it.
- **A title follows its heading on the node** after three quiet seconds, only while the two agreed before, and only
  over the title it followed: one that was set meanwhile, here or elsewhere, stays. A person who types a heading
  spends one change on it and not one a save.
- **A block changed on this device is told to the node** as the map tells a save (`sync_document`), by whichever
  program, keeper's own writes of other keys among them: else the node would hold an older `status` than the file,
  and the next edit elsewhere would be taken for a person's own value and left. The node is told once the drive holds
  that very version and this device sent it. A version of another device is never told from here: it does not show
  what became of the node since, and a tag a person took off would come back from every computer that was away. So
  what a phone changes in a block, which knows no graph, stays in the file; and so does a change made here while
  keeper was closed, where another device wrote in the file before keeper was open again. Text alone is never told.
- **Filing leaves it alone** (D-74). What a person set on the node stays through a filing, its undo and the next one,
  where the text says something else and where it says the same; the words of the text come and go beside it. None of
  the three writes a byte.
- **None of this is a word about the mark** (D-64). Setting a field writes no bytes, so it neither sets
  `keeper:written` nor takes it away, and what is told of a block never says that keeper's editor wrote it.
- **`private` in either place hides a note**, since a node can be behind its file and a note once shown cannot be
  taken back. Where the file says it, keeper refuses to take the tag off and says why: no file is written for a tag.
- **Last changed** is the time of the newest version (`mtime_ms`, else its event's), or the file's own where that is
  newer here. No save spends one of the 100,000 changes a domain has.
- **Not for** a vault in no drive, a drive that is not on the map, a phone, a note with no node here, and a saved
  space: its name and query are its own editor's. A recording's note keeps the block keeper writes for it.
- **Refused:** a clean-up of the blocks that exist; an `id` written into a bare file; a title kept in both places;
  taking a value from the file because it is newer.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-76 — Old versions may go after a time, and only the owner starts it

The drive's contract kept every version for ever (116.1, decision 4). Owner, 2026-12-23: old versions of large media
may be removed after a time, with a setting. graph-modules E09 S2 writes the rule before any server removes a byte,
because nothing brings a removed content back: `syncular/README.md`, *Which old versions may go*,
`syncular/files-retention.vectors.json` and `keeper-files-api::retention`. This amends decision 4 and no more: without
a setting everything is kept, as before.

- **The setting is a document of the drive**, `drive/versions.toml`, as `drive/search.toml` is (D-60): 0, 30, 90, 180
  or 365 days, for audio and video or for every file. keeper offers 90 days and media. The document itself has no
  default, because one that leaves a key out may have meant anything.
- **Whatever is missing, broken or not understood keeps the version.** A drive's own document that cannot be read is
  not passed over for the general domain's, a fact nobody could read is a line of the keep list, and a time that is 0
  is no time.
- **A name holds on every revision the content stood at.** A file that was only moved has a new revision and the same
  bytes, so a name on either keeps them. Names are read from every node that names the file: `kg_file_refs` leads to
  one, and a name given on a node that was archived since would be lost.
- **What nobody has accepted yet can be taken back**, so the versions of a file stay while an agent's, a tool's or a
  job's event on it or on a folder above it waits for a review. The epic's keep list has ten lines and this is an
  eleventh: without it an agent's change of many files could no longer be undone when its person looks at it after
  the days are over.
- **One that is kept keeps the bytes for all.** Contents are stored once, so the rule judges a content with every
  version of the domain that has it.
- **No version goes that was not listed for all its days.** A file that comes under the rule late, because it is moved,
  renamed or restored, or because a setting comes to cover it or to keep it for fewer days, has all its days from then
  on. So the first setting of an old drive removes nothing before its days are over. The moments are the file's last
  `create`, `move` or `restore`, the last event on each folder above it, and what the server writes down of the
  settings, because `config_values` holds no history. Any move begins the days again, also one within the scope: that
  keeps more, and what a path was long ago need not be worked out.
- **The server also writes down since when it lists a content.** The events tell nothing of a name that was taken away,
  a proposal that ended or a change that was accepted after a year, and the version would go within the hour. With the
  note such a version has all its days too.
- **A connection's days join the same rule** (D-56) as folders with days of their own, and code from GitHub goes after
  7. They count only where the drive's own setting removes something, and they stand in what the owner is shown and
  starts: a new connection is a wider setting. A connection may also say that its folder keeps everything, so a
  server that does not follow connections removes nothing where there is one.
- **A folder's days are for what its connection brought.** The source has the history of that and not of a person's own
  edit, so what a person or an agent wrote there goes by the drive's own setting, and so does what was moved there
  from elsewhere, another connection's folder among it. Where the folder keeps more than the drive it keeps theirs as
  long. Who wrote a version is the sender of its first event, a runner being a tool of a kind of its own, and where
  nobody can tell it is kept.
- **Only a person takes a version's name away**, or moves it to another version: by their own change, or by approving
  what an agent, a tool or a job proposed (`okf::admits_names`). A name is what keeps a version for ever, so an agent
  with a grant for the node must not be able to end it.
- **What was started is the narrowest setting since.** Days that went up and come down again, and a setting switched
  off and on, are listed again before anything goes.
- **A name for a version** is an entry `{revision, name}` in `keeper:versions`, at most 50 a file. The name of the
  property and its meaning stay, so the profile stays version 5.
- **`files.history` keeps its answer.** Installed clients refuse a page with a member they do not know, so a query of
  its own tells what was removed.
- **Status / owner:** the owner decided the removal, the days and the scope, and on the same day to go on by the
  recommendations for late arrivals, names and a person's edits in a connection's folder, each answered so that less
  is removed; built 2026-12-23 for the graph-modules initiative. No server follows it yet.

## D-77 — A module opens its own things over the map, and a recording plays there

graph-modules E03 S5: `node/open/v1` is asked for by the first module, Recordings. How the next one does it:
[river.md](river.md), *A module: a feature that stands on a node*.

- **A row says that its module opens it**, `{ to: "open", what }`, with the module, the id the module knows the thing by, and
  its title. So the map needs no node for it: a recording often has none, and one that is tied to a meeting has a folder's
  (D-69), which is walked into like any folder. No file's row opens otherwise than before.
- **The frame is keeper's and alike for all, the rest is the fill's.** It is a dialog over the map, which stays under it
  as it was; closing it is no step of Back and gives the focus back to the row.
- **Both come with the press** (`pressed.ts`), before anything is drawn: Escape takes the press back, and code that did not
  come is said in a sentence. The fills are bound beside the frame, so the map's opening code gains only the way to them.
- **A recording the index plays is opened by its session**, as a note's block is (`media_block_resolve`), with the transcript
  viewer whole. **Any other is opened by the entries of its folder in the drive**, also one that is on this disk in a folder the
  index does not cover (D-61), and one whose block Rust refuses, as for a transcript a newer keeper wrote: its sound plays all the
  same. The transcript is read by its entry and cannot be changed there. The player and the viewer got a prop for where a file
  is served from, and the viewer one for a transcript its host has read.
- **Sound is fetched when the person says so**, a file after another into keeper's cache, with the size said first. A
  transcript is small and is fetched as the recording opens. Sound that is here waits for neither.
- **What plays is what Rust would play:** the parts the transcript was heard from, else the recorder's own parts, and never
  another sound that lies in the folder. The transcript is the session's `transcript.json`, on every device alike.
- **Whether a sound is in the cache is asked by reading it as a text**: refused as no text it is there, refused as not cached
  it is not. That needs no new command and fetches nothing.
- **Stop is between files.** `files_readonly_get` has no way to end a transfer, so the file on its way comes to its end, and
  keeper says so. A new press waits for that one and does not ask for it twice.
- **It opens paused**, as a transcript does everywhere in keeper. The system's own player is no longer started from the row;
  *Reveal* is the way to it.
- **A node's own window and the web page have none of it**: no feature stands there, and the window gate is as it was.
- **Refused:** the module a file lies in deciding how the file opens, which would change every file in the recordings folder;
  the recording's files put into the drive's folder by *Fetch*, which is what a pin is for; sound that starts by itself.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-78 — Activity and settings say what is so when they are read, and nothing of it is stored

graph-modules E02 S6: an agent that asks `graph.level` for `activity` or `settings` hears how things are now. AD-4 has their
levels computed when they are read, since live readings are no graph events.

- **By a rule, and no model.** So such a text has no mark, is never out of date and waits for nobody's approval. A
  description or an overview stored on such a node is not read there; the notes a person wrote on it follow level 2.
- **A module is the sum of its parts**, and a part says three things: a few words, a sentence, and its lines. Level 0 is the
  few words of all of them in one sentence, level 1 a sentence for each, level 2 everything. Parts today: sync and jobs in
  `activity`, what the search leaves out and the connections in `settings`.
- **A part answers on a node of its own module as well**, with its sentence and its lines. So epic graph-activity gives a
  module its levels by adding a part to the two compositions; how is in [river.md](river.md).
- **The reading is its owner's.** `keeper-files`, `keeper-jobs` and `keeper-settings` make the words of what they own and hand
  them over a port, as a file's text is handed over. The graph module knows none of them.
- **Who may read the domain may read this**, and the port does not say who asks. So a part holds only what is the domain's:
  every member has its jobs, its files and its shared configuration. This device's figures are for keeper's own window
  alone and are left out, as are a person's own settings.
- **New to an agent is the shared configuration.** Until now no operation answered it over the local socket. It hears now which
  folders and tags the search leaves out and which connections there are, of a domain its person listed, and nothing else
  of a document.
- **Not said:** a connection's account, where its secret is kept and which machine runs it; a worker's or a server's own
  sentence; the text of an error; the name of a file no row of the domain has yet. The first may hold a secret, or a path
  outside the drives.
- **The organisation's list is said by what it does here.** It holds for a drive that has none, but its text is another
  domain's (INV-1). So of its lines only those are named that stand for something in this drive, beside the size above
  which no file here has its meaning read.
- **What is not known is said to be so**, by each part for itself: rows that were not pulled yet are no "none", and a document that
  does not read is no missing one, here and for the index of a person's notes. With the server out of reach, jobs are said as they
  were last heard of. Failures are counted since a time the sentence names, a day at most, and only as far as the pages
  of their months are here.
- **A reading writes nothing and asks no server.** It opens a domain's files as this device holds them, with no transfer and no
  subscription, and leaves the jobs' queue file alone, which `jobs.ls` stamps.
- **Not on the map.** A frame is read once and stands, so a reading in it would grow old and still be called current. The
  stones of `activity` get theirs from feeds, which follow it.
- **Refused:** a text kept for some seconds, which would be a store with an age; levels made by the window, which an agent
  does not reach; and the features and the channel among the settings, which `app.home` answers for the device as a whole.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner of the levels is AD-4.

## D-79 — A node may hold the address of a place in a program, and an older keeper stops at one

graph-modules E07 S3: `obsidian://open?vault=a` names a note in another program as `https://…` names a page, and the
grammar of `$locator` refused it, because its list of schemes is closed. An eighth kind, `program`, opens that list and
nothing else: `syncular/README.md`, *Reserved members*, and `locators[]` of the vectors. No view, no act and no setting
came with it, so a person can neither write nor open such an address yet. A program that hands `graph.apply` a node
with one is no longer refused by keeper itself but by the server, which knows no such kind before story 7.4.

- **A kind with a grammar of its own.** The other seven kinds, a `selector` and `okf:resource` go by the three grammars
  there were, with the same eight schemes. So an address of a program is admitted only where the envelope says it is one.
- **A list of what is refused, because programs cannot be listed.** It stands once, in the vectors
  (`program_refused_schemes`); keeper's copy is held to it by a test, and each scheme has a vector. A scheme is lowercase
  and holds no escape, so it has one spelling, and nothing has to be folded or decoded before it is compared.
- **`files` is on the list too.** The story's list had `keeper` and not `files`, but `files:<domain>/<id>` is the text of
  an `internal` locator and names a file of a domain. Under `program` it would have been a second way to name one, past
  the rule that a node names no other domain (INV-1).
- **Six more were added when it was joined:** `applescript`, `ms-officecmd` and `ms-appinstaller` run or install what their text
  says, `search` is the other spelling of `search-ms`, and `chrome-extension` and `moz-extension` reach into a browser's own parts.
- **No secret, wherever it stands.** The rule on the keys of a query holds for the whole text, because a program may read
  `app:token=1` as another reads `app://a?token=1`. An `@` is refused everywhere: `sip:name:word@host` has a password and
  no `//`. An apostrophe is refused with the quotation mark. All of them can be written as escapes, and story 7.5 has to
  write them so when a person pastes an address that has one. So that this lets no password in, what stands before the
  query is looked at decoded as well: `sip:name:word%40host` is refused, and a mail's id with a `%40` is not. What stands
  in a value is not looked at, as in a URL.
- **The server says where the kind is taken**, `program_locators` in a domain's entry of `GET /databases`. Only `true`
  counts. Any other value is read as nothing and the domain stays listed: a wrong word there must not hide a drive.
- **What the last released keeper does with such an event**, tried on 2026-12-23 with `keeper-graph-protocol` of 0.14.3
  and the same event once as `https` and once as `program`:

  | what it reads | `https` | `program` |
  | --- | --- | --- |
  | the event's digest and count (`Event::check`) | taken | taken |
  | the event for the copy its queries read (`EventFrame::check`) | taken | refused, `invalid_change` |
  | the node (`graph.get_node`) | taken | refused, `unsupported_version` |
  | a page of the history | taken | taken |
  | a walk row with the node | taken | refused, `invalid_change`, and its page with it |

  By that release's code the second line is `prefix.corrupt`. The copy made last stays and is old from then on: a query
  that takes an old state is answered from it while the person's rights in the domain are the same, and every other is
  refused. A device that has no copy yet never gets one, and each try reads the history again from its start. Nothing is
  lost: a keeper with this contract reads the same rows. But no change on the server takes the event out of the history
  again, not even one that archives the node.
- **So the kind waits for the devices.** No such node is written in a domain before every client of it carries this
  contract; the server has a switch for each domain (story 7.4), and it is off.
- **Refused:** a list of the programs that are admitted, which would need a release of keeper and of the server for each
  new one; folding the case of a scheme, which would make the text that was checked another than the one
  that is opened; and skipping an entry whose `program_locators` is no `true` or `false`, as one of an unknown `kind` is.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-80 — An agent's result is one proposal, and what it is tied to waits on the device that made it

An agent that finished something would need three writes: the file, its place and what it was made from. The person
would decide three times, or the last two would be forgotten. graph-modules E04 S5 makes it one operation of the
files module, `files.hand_in`, and settles what no server table has room for.

- **It is itself the proposal**, so the socket's rule makes it one in every write mode but `refuse`, `apply` included, with the
  person of the device as its only reviewer and a week to live. The caps on open proposals and their bytes hold, and with
  them the 768 KiB a file proposed from the socket may have.
- **It creates and never replaces.** The change is a new file in `inbox/review`, not a put that may turn out to be one over
  another. A name that lies there, or that another open proposal of the person's will give, gets a number, and the
  answer says so. Where the name is taken only later, the server refuses the approval.
- **Place and sources wait in this device's record** (`wire/proposals.jsonl`), by the ids of their nodes, because a file's
  proposal has no place for them and the contract was not to change for it. Settings shows them, so what the person
  approves is what is rendered; a hand-in that names something gone since cannot be approved, only rejected.
- **After the approval the graph part is the person's own edit.** keeper notes the approval before it sends the
  decision, and what sends the waiting edits ties the file once the drive has it: its node, one `keeper:target`, one
  `sources` for each. A stop of keeper in between loses nothing, and a second look makes nothing twice. It waits for the
  link, so that the import, where it was first, is seen and only told what is missing.
- **It is over when the server has taken it, not when it was sent.** A change that another edit was first with is let go
  of and planned again: keeper made it, so nobody is asked to make it again. It never joins a waiting edit of the
  person's, which would be refused with it. What the server refuses for good leaves the file without a place.
- **Approved elsewhere it has no place**, also when this device sees it later: there the person saw a file and nothing
  else, and nobody ties what they were not shown. They choose a place when they file it (D-74).
- **It takes no mark and says nothing of itself.** Its bytes are the proposer's by their event (D-59), so it stays outside
  content for agents until it is filed. What was archived meanwhile is left out of the tie, and so is the place once the
  file has left the inbox.
- **One refusal for every bad link.** Another domain, a node this device does not hold, an archived one and what is no link
  at all get the same bytes, so a program learns of none of them (INV-1). A place that is there but is no collection is
  told, since the caller may read it.
- **Only a program on the socket hands in.** At keeper's own window and at a command line on a state of its own there is no
  record to keep the rest, so both are refused.
- **A program's put over a file in `inbox` is proposed under `apply` too** (E04-REQ-20). The gate of `files.put` asks the replica
  whether the file lies there; one that cannot be looked up counts as one that does. A note its person made offline has
  no row yet and waits in the put queue, so the put itself looks once more at what it would write over and is refused
  (`CONFLICT`) rather than saved: asked again, it is a proposal. A new file there, a move and a delete follow the write
  mode as before. So a program that may apply can still move a note out of `inbox` and put over it there; the mark goes
  first in every folder (D-64), so no agent takes the result for the person's words.
- **A rejection in Settings is no refusal.** keeper-hq answers `proposed` to a recorded rejection of a file's proposal, which the
  list told the person as "keeper-hq refused it".
- **A link a text gives is not made twice** when a waiting change with a tie is planned again over a node another device
  made of the same file (D-69). What a person connected by hand in that change stays. Where that node was archived
  meanwhile nobody says what it links to, so the change is left to its person.
- **Refused:** a column for the relations in the files contract; tying the file from any device that sees the approval;
  letting the agent propose the relations as a second proposal; the bytes as plain text beside base64, until an agent
  shows that it needs them.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative, story E04 S5.

## D-81 — Every file shows its versions, and one is put back by naming it

graph-modules E09 S1: the server keeps every version of a file (116.1), and only a note showed them. Now a file on the
map, in the Files view and a note of a drive show one list, `src/components/viewers/file-versions.tsx`.

- **A row is a content the file held**, as the contract counts versions (D-76): from the operation that gave it to the one
  that gave others. A move, a deletion and a change of the mode alone are no row. Rust reads them from `files.history`, which
  stays as it is. That query answers the oldest first, so the whole history of the file is walked for a page; it is
  read by an index, a hundred events at a time.
- **A version is named by the revision that gave it.** Any revision the content stood at leads to it, as a name of 9.3
  does.
- **A row says what kind of change it was:** created, changed, a change taken back, or restored. *Restored* is a content the
  file held before, whoever put it there: the history has no other word for it, and it is true either way. What was
  proposed is its proposer's, with who approved it.
- **Three operations beside `files.get`'s `revision`:** `files.versions`, `files.compare` and `files.restore`. The page of a
  history, whose a change is and which lines differ are Rust's to say, and a program on the wire asks the same.
- **A restore names the content and sends no byte.** It is the contract's `files.put`, over the revision the file has now,
  naming a content the server holds. So a video of 2 GB is put back as fast as a line, and the limit of what the map may
  send is none here. One whose content was removed is refused with `content_absent`.
- **It never waits in the queue.** Whoever restores looks at the list. Sent an hour later it would come over what they never
  saw. Without the server there is no restore, and there was no list either.
- **What it was asked over is part of the question.** The window names the newest version it shows; if the file has another,
  nothing is written, not even a copy, and the list is read again. A file that was only moved or renamed since is
  restored where it lies.
- **Bytes that only this device has go first.** A put that waits, or a file in the drive's folder that is none of its versions,
  stops a restore. Else the edit would come back a moment later as a conflict copy. Text that was not saved yet turns
  Restore off on the map; in Files it stays, and is shown over the restored file as what it is.
- **The copy in the drive's folder follows at once up to 16 MiB,** for what is open there is read again. A larger file comes with
  the next round, as from any device, and a restore does not wait for it.
- **A restore takes the mark of a person's own text away** (D-59, D-64). An old version may be anybody's bytes, an upload of
  that very person among them, and no event says which. So a note in `inbox` that was restored is outside content to agents
  from then on, and nothing gives the mark back (D-74). An open point for the owner, if it should be softer.
- **An older version opens in the viewer the file has now**, read only. The readers of this device's cache name it by its
  content id, and the server is asked for the grant of just that content each time, so the history is not read for every
  range of a video. Nothing here can say whose content an id is, so without the server an older one is not served, while
  the file's own goes on. The mark of what is labelled, the phone's budget and a full cache count as for the file.
- **Lines are compared without their ends**, by the library, the algorithm and the three lines around a change that a note's
  own history used. How the lines end is said beside them: a file that went from one kind of line end to another would
  else be changed in every line. At most 2 MiB a text, what the text viewer shows, and 5,000 lines of an answer. Of anything
  else both versions' facts stand in two columns, and nothing is fetched to say so.
- **On the map the node hears of it.** After a document was restored, its node takes what the text says of itself, as after a
  save. Files and Notes leave that to the drive's next import, as their saves do.
- **The list stands beside the file and never over it.** What it cannot say leaves the file open. It loads with the press,
  and the map's opening code did not grow.
- **A node's own window reads versions and restores**, for it may save the same files: `files.restore` is admitted
  where `files.put` is.
- **Where the comparison lives:** the story named `keeper-core`, which the files module may not depend on. It is in that
  module, `keeper-files/src/module/versions.rs`.
- **Room for what comes:** a name stands beside the time of a row (9.3), `content removed` in place of its second line (9.5).
- **Not here:** a vault outside the drives keeps the history it had; a file opened in a panel beside a note or a session has no
  list yet; an old version of a document that keeper draws only from a folder (Word, slides) is told by its facts.
- **Refused:** `files.reverse` for a restore, which takes back one change and is refused as soon as another followed; a field
  of `files.put` for it, which every caller of a put would have to know about; a restore that sends the bytes again.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative, story E09 S1.

## D-82 — What keeper does stands on its nodes, and on each only what is that drive's

graph-modules E05 S1: Activity, Sync, Jobs, Notifications and this device are fills of the modules of those names (D-65), and
stand on a stone of their own where no drive has the node. How it looks: [river.md](river.md).

- **Activity is a sum and reads nothing twice.** Its line of a module is what that module's place publishes, picked by the id.
  So the two never disagree, and `tokens` and `logs` will have their lines as soon as they have places. The jobs and this
  device's figures left it for places of their own, `jobs` and `devices`; the ids there were stay, and so do the pins.
- **Its flag speaks for what needs the person:** a failed job, then a drive's trouble, then the agents at work, then what runs.
  What is new is left to Notifications, which has it from the same causes.
- **A place says itself what it has of some drives** (`PlaceVm.within`). The map asks on the stone of their nodes and draws nothing
  else there, also when that is every drive on the map, since this device may hold one that is not on it. The others are
  taken out of what was read before anything is worded, since one row may speak of several drives and a count always does. The
  features do not learn where a person stands, and the map does not learn what a row means.
- **What is about no drive is on no drive's node**: a new keeper, a recording, a message to send, push that does not
  work. A feature's own stone, which `All of …` opens, has everything.
- **A flag leads to the node only when that says what the flag says.** A flag is for all drives. One that says `1 conflict` and
  led to a node that says `Up to date`, because the drive of the conflict has no such node, would send the person away.
- **The strip has a line for each part.** A strip leaves a feature's rows to its own stone, and the modules of Activity are what
  a person came to its node for. On a drive's node a line leads to the module's node there when that says the same, else to the
  module's own stone, as a flag does. A strip always says its reading too, where that is these drives' own.
- **Settings:** for Sync what this device keeps of each drive, for Notifications its switches, for Devices the name. The folder,
  what is pinned, the release and the name are only said here: the first two are chosen in Files, the name in Settings, where Rust
  says why one is refused, and for the release keeper has no switch anywhere. **Jobs and Activity have no fill of settings:**
  Jobs has nothing to set and leads to its section, and Activity has what its parts have.
- **No part of `graph.level` for this device and for notifications** (D-78). The figures are read by the window's shell and are
  for that window alone. Notices are worked out in the window from the person's own agents, approvals and drafts besides the
  drive's jobs and files, which other members of the drive must not hear of; what is the drive's in them, jobs and sync say.
- **An age, or not known, never a zero.** A figure keeps its age in the flag too. With every drive out of reach Jobs says when it
  last heard, and with some of them `None running in reach`. Keeper leaves a drive whose jobs it did not open out of its
  answer, so Jobs compares that with the drives it stands on and says `Not known`. Sync says `Not checked`. A reading that is not
  known says so as data (`PlaceReading.unknown`), so that Activity does not call the sum of it quiet.
- **Nothing is written.** A test lets every feed read for an hour and holds that no operation that changes something is called.
  This device is read only while its line or its stone is in sight.
- **Refused:** a place for each drive, whose pins would have another id for each; filtering the rows on the map, which cannot
  take a drive out of a sum; readings on the rows of a folder's own list, a second place for the same words.
- **Known limits.** The Rust part of sync knows nothing of files in two versions, so an agent hears `in step` where the stone says
  `1 conflict`; that part is `keeper-files`'.

## D-83 — A node stands for a web page, and what opens it is one list by its locator's kind

graph-modules E07 S1: a person puts the address of a web page on a place of the map, and its node opens it. How the next
kind joins: [river.md](river.md), *What stands for something outside keeper*.

- **keeper points and hands over.** What is behind an address is never fetched, before a press or after it: no title, no
  icon, no preview. A synced copy is a connection, and another thing.
- **The node is a `Resource` with a `$locator`** of the kind `https`, managed `external`, without a version. The address is
  the locator's text and nothing is written into it: no parameter goes, no slash comes. Letters beyond ASCII are encoded
  before it is asked for, and the dialog shows it so.
- **It is made by `connect`**, whose new node may have an `address` where a collection comes to hold a `Resource`. A kind of
  `graph.edit` of its own would have taken its description over the 6,000 bytes an agent is given, and an operation of its
  own would have said the same thing twice. The edit of a program's address (E07 S5) takes this way too.
- **One address stands once in a place.** Asked again, the edit makes nothing and answers `ok` with the node that stands
  there in `created_node`, one that still waits on this device too; so does a proposal of it. The same text is the same
  address: `/a` and `/a/` are two. Another place may have it as well.
- **Rust says why an address is refused**: a sign-in in it, before the `@` or in a parameter that is named; no `https`; no
  site; a sign that has to be written encoded. No sentence repeats the address, for it may hold a secret, and no log does. The
  grammar is the contract's and is asked as it is. It takes no name after `?` or `#` with a sign in it, encoded or not, so
  an address like `https://app.example/#/settings` or one with `?filter[]=1` cannot be kept; keeper says so. Only a change
  of the contract could let them in.
- **A person places it, and no path does.** So its place may be changed like that of any node no file is behind.
- **A frame says of what kind outside keeper a node is** (`source` of a river's node), so a press knows the way without
  asking first, and a file's opens as before. The address itself comes with the press, from this device's own copy.
- **Opening is one list by the kind** (`src/lib/sources/resolvers.ts`), in which each kind of the contract stands once; a
  test fails while one is missing. A web page goes to the browser at once, as every web link in keeper; a node of the kind
  `https` whose text is no web address does not. Any other kind shows its address with `Copy`, in the frame of
  `node/open/v1` (D-77) or, where nothing stands over the map, in the Inspector.
- **Only a person opens.** No operation of the catalogue takes an address to open; an agent reads the address of a node as
  data, as before, and may propose a page like any edit.
- **What was added is said above the map**, with the one press that takes it back, as for a topic (D-71).
- **It waits in no inbox.** It has no file and no text of anybody's to read, and it is put on the place it is meant for.
- **Refused:** reading a page's title when it is added, which would be keeper's first request to an address of somebody's
  choosing; a link in the page instead of a button, since a browser may look up a host a link names before it is pressed.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-84 — A folder's text is held against what its members say

graph-modules E02 S11: `okf.describe` writes a folder's sentence from its members (story 2.2 of keeper-hq), and a
folder's own entry does not move when they do. So its `okf:source_content_id` is `{entry_id, members}` and names no
revision: `members` is a digest of the members' descriptions (`syncular/README.md`, *What it was made from*). keeper
makes the same digest now and says stale or current by it. An older source with a `revision` reads as before.

- **One rule, and each reader brings the digest** (`generated::read_node`, `members_digest`). The map, `graph.level` and
  the inspector take it from this device's rows, `graph.inspect` from the projection at the position of the node it
  read, or from the server's walk where no worker is admitted.
- **Not known is an answer of its own.** It is given for a source with neither shape or with both, and wherever not every
  member is at hand:

  | reader | not known when |
  | --- | --- |
  | this device's rows | the graph's first pull is not over, or a member's node is not here |
  | the projection | the folder is archived, or the query passes a limit: 1,000 described members, its size or its time |
  | the server's walk | the folder is archived, has more than 1,000 members, or has one whose words the walk withholds |

  A walk cuts a description at 512 bytes, so a cut one is read whole from its node, for 32 members at most. The pages of
  a folder with more than 200 members are not of one moment: one that is put in another order meanwhile can be missed,
  and the text reads as stale until it is read again.
- **The server reads a source with both shapes by its `revision`** (`sourceDoc`, story 2.2 of keeper-hq), against this rule.
  Nothing writes such a source. `sources[]` of the vectors shows the difference; the server still has to follow.
- **An open map follows it.** `graph.watch` names a folder when its digest changes, though no row of the folder did, and
  when the first pull is over. A member's new title is no tick of its folder.
- **A folder without an overview owns an empty one.** A description is marked by its summary's content alone, so the
  server writes that content with no text. keeper shows no overview then, as it did for a blank one before.
- **A walk's row cannot say "not known"**: its `stale` is `true` or `false`, and `false` stands for both. The row is
  strict, and an older keeper would refuse a third value with the whole page. The contract now says so.
- **The profile stands as it was.** The meaning of `okf:source_content_id` in `okf-profile.json` still speaks of a document
  alone: it is part of the definitions a domain's graph holds and their digest is pinned, so a word there would be
  a new version of the profile.
- **Refused:** a revision of the folder that counts its members' changes, which would be a write for every sentence; asking
  the server for the digest, which the map cannot do offline; and calling a text current when a member is missing.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner of the levels is AD-4.

## D-85 — One press decides every text proposed for a folder, and each is an event of its own

graph-modules E02 S3: `okf.describe` files a proposal for each file and folder, so a reviewer would press once for every
one. The owner decided on 2026-12-23 that one act covers everything proposed in one OKF directory (AD-5).

- **What belongs together** is what lies in one OKF directory, a folder directly below a module, however deep. What lies
  in a module itself is read under the module. `graph.level` says what a directory is, and nothing here says it again.
- **Only what a reviewer reads is taken along.** A proposal counts as one of these when it writes the title, the sentence
  and the overview of one node, the names of a generated text, and nothing else, and when its words would keep their
  mark as a model's. Whatever does more, or puts words where nobody sees them here, is a proposal of another kind, and
  so is what the person or a program of theirs proposed. One that would write over another content than the overview
  that stands there, which may be a person's note, is shown and never approved.
- **Every word stands on the page before the press**, none folded away: whose it is, the new words beside those they
  replace, whether a person wrote those, and that a text comes from a conversation. A press sends the digest of what was
  read; another text in its place is not decided.
- **A press is one `graph.decide` for each text**, so each has an event of its own and is undone by itself. They go from the
  bottom up, because a folder's text records its members' sentences. With a member left open or refused the folder's text
  still lands and is out of date at once; that is said before the press.
- **Approving stays a person's, in keeper's own window.** The press is a command of the window (`texts_ipc`), and undoing one is
  too. The catalogue has no operation for a folder, `keeperd` only reads the texts for its window, and an agent's door
  offers what it did.
- **What cannot land any more is not sent.** The server ends a proposal when an approval finds its node changed, so keeper
  looks at its own rows first, and such a text stays open with the reason. One the server refuses, because the contract
  admits no text from that source now, stays open too. What changes between the reading and the press the server still
  ends, and keeper says so. Once the server is out of reach nothing more is sent. What became of a decision that had no
  answer is asked for as soon as the list can be read again, so what landed can be undone.
- **Refusing is one act as well**, and takes what cannot land. It has no way back: a refused text is not proposed again until
  what it was made from changes, and that stands beside the button.
- **`Undo` is offered until keeper's window closes**, as for a filing (D-74). Later it is `keeper-cli graph reverse`.
- **It stands where proposals are decided today**, Settings › Local socket, whether the socket is on or not, since these
  come from the server. Notifications has a row for each folder, and the folder's stone says how many wait. Both only lead there.
- **A tie of a place may speak** (`PlaceTie.says`): then the stone it is about says it, though the place has no flag.
- **How many wait is the server's to say**, asked once a minute while a map is open. A revision never changes, so each is read
  once and kept in memory. What the map of this device does not have is counted, and a drive that was not read is named.
- **Refused:** one command that decides many, which would be one event for all or a change of the contract; an approval from
  the map, where nothing is approved (D-49); and leaving a folder's text out by itself when a member stays open.
- **Not on a phone**, which has no such section. No limit is set on how many texts one press decides.
- **Status / owner:** the owner decided that one act covers a directory; built 2026-12-23 for the graph-modules initiative.

## D-86 — The Devices stone lists the person's devices, on their own drive alone

graph-modules E05 S2: the stone of the module `devices` lists every device of the person's, as Settings does. The figures of
this one stay as D-82 has them. How it looks: [river.md](river.md).

- **The person's own drive is a personal one that names them and nobody else**, the rule by which the local socket lets an
  agent into one. The kind alone does not say whose a drive is: a person may be a member of somebody else's. In any other
  drive a node of this module is a plain folder: Activity has no line of devices there, also while the code of Devices
  loads, and no settings node of it is offered. While it is not known who is in a drive its node does not count, and
  where no node does Devices has a stone of its own.
- **This one is first, whatever became of it.** Then the others by name, as a person counts (`phone 2` before `phone 10`),
  and the removed ones last, each saying `Removed`. Where this one was removed itself it says so in its place.
- **A silent device has no figure, and no zero.** Another device says `Shares no figures`. What one shares later (E05 S3) stands under
  its row, as the figures of this one do.
- **Why others are missing is said**: no server is set, keeper will not contact its address, this device is not connected or
  was removed, the list is not here yet or could not be read. Without a server this one is called `This device`: the name is
  the server's.
- **Two streams keeper had, no new command.** Of the server's status only the phase, the name and the devices are kept, so
  that nothing on the map moves when a message waits to be sent.
- **A phone has the stone too** once it knows another device. It says that it does not tell what it uses.
- **Known limit.** Until keeper has read its server's address, for a moment after it starts, the status says that none is
  set, and so does the stone; Settings says the same then.
- **Refused:** going by the kind of a drive alone; removing a device from the stone, which stays in Settings.
- **Status / owner:** decided and built 2026-12-24 for the graph-modules initiative; the owner.

## D-87 — Tokens are summed from what answers recorded, and what is missing stands beside the sum

graph-modules E05 S4: the stone `tokens` says what the person's agents used, by agent and model, for today and for seven days.
`sessions.usage` answers it for 1 to 31 days.

- **It sums what is recorded and nothing else.** An answer carries its usage (`messages.metadata`), which its runtime made of all
  the turn's calls of a model. keeper counts no text itself, and says no money, for it knows no prices. How full a conversation
  is stays a figure of its own (`hq/context.rs`).
- **An answer without a figure is counted, and is no zero.** So is one whose metadata does not read, and one with half of its
  figure, since the sum would say that the other half is none. A question to the person is no answer; nor is the beginning of an
  answer that has ended since.
- **The sum says how far it can see.** A device holds the newest month of each conversation and the one that is now, and of an
  archived one nothing. So beside the oldest month it follows it says how many conversations of these days are not wholly
  here, and that it is not connected. Where nothing is counted and something may be missing, today is `not known`.
- **What it cannot see:** an answer moves nothing of its conversation, so that there was one is known by the person's last message and by
  how far they read. One that nobody read, long after the question and in a conversation archived since, is told by nothing.
- **A day begins at midnight on this device.** The months of the conversations are UTC's, so the first hours of a month may lie
  in the one before.
- **Only in the person's own drive.** What they used is for no other member of a drive of several people. The node of such a drive
  is a plain folder, `graph.level` names no tokens there, and the feature's own stone says that these are not counted. Whose a
  drive is comes from the kind of its domain; where that is not known, there are no figures.
- **One reading, two ways to it.** `keeper_core::hq::usage` reads the domain's replica at each question, and stores nothing. The
  stone shows the answer of `sessions.usage`, `graph.level` a part made of the same (D-78), and Rust words the figures for both.
- **A part may not be there at all** (`LiveReads::stands_in`): that is neither `none` nor `not known here`. What is one person's
  alone uses it, and logs will.
- **`keeper-cli` follows no conversation.** Its part says so in a person's own domain, and no sum of nothing.
- **Old sums keep their age**, before their words: what they call today may have been yesterday.
- **T3 Code's tokens are not read**, and the stone and the level say so while the companion is on. Its lists and transcripts hold no
  figure; what it answers about tokens is not known yet.
- **The sums stand on the node itself.** Nothing else is in that folder, so its strip lists them as it lists the parts of
  Activity, and each leads to the stone that has them all.
- **Refused:** a table of sums kept beside the replica, which would be a store that can be wrong; two drives as one sum, which no
  drive would have used; and an estimate for what recorded nothing.
- **Status / owner:** decided and built 2026-12-24 for the graph-modules initiative; the owner. Open: where the company's figures
  belong.

## D-88 — A person connects a source as a form, and Sync names the runner that did not come

graph-modules E11 S5: the documents and the runs of D-56 as a person sees them, in Settings and under Sync on the map. How
it looks: [connections.md](connections.md#in-keeper).

- **One view model joins documents and jobs**, `keeper-settings::connections`, with `due` and `late` by the contract's
  own functions; the runner's commands read a run by the same ones. It is a stream of its own, sent when a row changes
  and when a run becomes due or late with no row that says so. So the window reads no clock: a time is written out as a
  moment, `late since 23 Dec, 11:00`, never as an age.
- **The form writes the whole document**, and only over the one it began with. Where that was changed or taken away
  meanwhile, nothing is written and the person is told. What this keeper cannot read has no form.
- **Read-only is learnt from the server.** The contract tells no device a person's role, so keeper cannot know beforehand
  who is no owner. The form is open until the server refused a change with `config.writer_refused`; from then on the list
  is read-only with that reason, kept with the replica, and the person may try again. The next change that is taken opens
  it. A role in the domain's entry of `GET /databases` would say it at once: that is a change of the contract.
- **A token stops in the window.** The shapes of a credential come from Rust with the view model, so there is one list of
  them. A text one of them fits is not put in its field, and a secret that is no `op://` reference is not sent. Rust and
  the server refuse both again. A document that does not read is shown without its text where that has such a shape, or
  something under a key that says it is a secret.
- **What a run found stands until another one looked**, though a run failed after it: a conflict is not settled by a
  runner that is signed out.
- **Nobody is late from out of reach.** A device that does not hear the drive cannot tell a runner that is away from a
  link that is down, and a run it last heard of as running is said so.
- **Late says that the runner has not started it**, not that the machine is gone: a runner does one run at a time, and one
  named a minute ago finds what its forerunner left.
- **What the rows do not reach is not claimed.** A device holds the jobs of this month and the one before. That a
  connection never ran is said only of a document younger than those, and a run is late since then at the earliest.
- **Sync now is one job.** It is refused while a run is open or on its way, also while the drive's other runs are not on
  this device. One asked for without a link goes out with it, with no window open. It goes through the queue every reader of
  a domain's jobs here shares, whose file is now read and written under one lock for all of them, which is let go while a
  command is sent: two readers could write over each other's command before.
- **A page of jobs is asked for once** for as long as a replica is open. A stream that asked at each reading would start a
  round in every drive with every change, and would wake itself where the server refuses a page.
- **The rows are a chunk of their own**, loaded once the map has drawn, and so is the section of Settings. A connection's
  row always has its drive's mark, and says the drive's name too where several follow something: the map draws no mark for a
  drive that is not on it.
- **The flag of Sync speaks for them too**: a late runner, a failed run, conflicts, then a run under way. What a drive
  itself needs the person for comes first.
- **A `node:` job that is listed waits for its node** and is no longer said to wait for node placement: a domain without
  it refuses the job.
- **Left for later:** the choice between two versions (E12 S4), whose place is the row of a conflict; an operation for
  agents, which none may use to change what a drive follows; and what an agent hears of connections in `graph.level`.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-89 — An address leaves keeper through Rust, after a question, and a path is shown and never opened

graph-modules E07 S2: a repository, a folder, a bucket and a database open from their nodes (D-83 left them with `Copy`).
How a kind joins: [river.md](river.md), *What stands for something outside keeper*.

- **One pure function says what may leave** (`keeper_core::platform::open_source`), by the node's kind and the address's
  own scheme, both named in a list: `s3` for a bucket, `sftp` for a server's folder, `postgres` and `postgresql` for a
  database. What is not named, and what the contract's grammar would refuse today, is copied by the person and opened by
  nobody. The page only offers the press; one table of cases holds both to the same answer.
- **The page names a node, never an address.** The command `source_open` reads the address, its kind and who wrote it from
  this device's copy of the graph. So no window can have keeper open a text of its own, and a yes counts for the address
  the person saw. No operation of the catalogue opens anything. The rights of a webview are as they were.
- **A path is shown in the file manager.** No file is opened, so none runs; a folder is only shown as well, since an
  application of macOS is a folder and would start. The disk is asked for a path once the person said yes: a look at one
  may mount a folder of another computer.
- **The program is the one that says it takes the scheme.** On Linux keeper asks GIO for it and starts nothing where there
  is none. `xdg-open` would give such an address to the browser, and nobody would hear that no program took it. On macOS
  `/usr/bin/open` does it and says by a number when there is none. The address is one argument, byte by byte.
- **A repository's web page needs no question**, as no web link in keeper does. It opens without the `.git` at its end.
- **Who wrote it** is told by `graph.view_node` (`written_by` of the locator) and not by a frame: only an opened card
  asks. It is read from the events of this device's own copy. An address is the person's own when every event that gave
  the node this address was theirs, direct and by their own hand. One by anybody else makes it that one's, also where the
  person put the address back later. While the history is still on its way nobody is named. A proposal is its proposer's,
  whoever approved it, and the person's own proposal is a program's: only what may not write for them proposes for them.
  What cannot be told is unknown and is asked about.
- **`Always on this computer` is for one scheme and for what the person wrote**, and the card says so once it is ticked,
  with `Ask me again` beside it. It is kept as `sources.allowed_schemes`, of the travel class **`never`**. The story said
  `this_device`; but such a setting stands in a file of the account's repository, comes back from it, and may be taken
  over by a new device, so somebody else could allow a scheme there.
- **A sign-in is said and never named.** `needs_sign_in` says that there is one, and the reference stands in no answer of
  `graph.view_node`; the property `$locator` shows `true` in its place. keeper reads no store of secrets for it.
- **For `program` (E07 S5)** there are the same question, the same setting and the same command. It takes a line in `way`,
  one in `RESOLVERS` and its own grammar. Until then it is copied.
- **Refused:** a question by the system's own dialog, which shows no address of 4,096 signs whole; deciding in the page,
  which shows what others wrote; `ssh`, which would start a terminal's session; turning `host:/srv/a` into an `sftp`
  address, since what the person agreed to is what is written.
- **Known limits.** The question stands in keeper's own page, so a page that was taken over could answer it itself; it
  would still open nothing but an address of a node on this device, by the schemes named here. A program that the person
  lets write as themselves (`wire.writes` is `apply`) is told apart from them by nothing, here as anywhere. On Linux an
  `sftp` address goes to a program that says it takes `sftp`; a file manager that could show it and does not say so is not
  asked. A phone opens none of these.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner. The macOS half is compiled
  by CI's macOS job alone.

## D-90 — A version has a name that only a person ends, and a variant stands under its main file

graph-modules E09 S3, over the contract of D-76 (`keeper:versions`, `keeper:variant_of`) and the list of D-81.

- **A name stands at a revision, and any revision the version stood at leads to it.** `files.versions` answers each version with its
  names, read from this device's rows of every node of the file, an archived one too, for each of them keeps its version. An
  edit goes to the file's own node. A name an older node of a recreated file keeps is shown, and stays where it is.
- **One edit is one entry of the list.** Every other entry stays where it is, and the last one takes the property with it. The
  change names the node's revision, so where another device was first it is refused and nothing is written over; the person
  sees what stands there now and presses again. It is not repeated by itself: they are asked to look first.
- **A file without a node gets it with the name, in one change**, where its folder is, as `add_entry` does.
- **Only the person at keeper's own window takes a name away, or puts another in its place.** The server takes a device for its
  person, so each way into the graph is held here to the contract's rule (`takes_name`): `graph.apply`, `graph.enqueue`,
  `graph.propose`, `graph.edit`, `graph.edit_version`, and for the command line, which an agent may run, also the approval of
  a proposal and a reversal, `graph.decide` and `graph.reverse`. It asks what the node holds before and after, so a change
  that writes the whole node is caught, and one that leads the node to another file. Of a node this device does not have, or has at
  an older revision than the change names, nobody can say here what it holds, so its names are not touched. A program may give a
  name beside the others.
- **A program does not propose it either.** The contract would let a person approve such a proposal; keeper's own window has the
  same thing two presses away, and a proposal among many is where a name would go unnoticed. What a server's job proposed is
  still decided in the window.
- **The names are no property among the others.** The panel and the Inspector show them as names and say where they are set.
- **An operation of its own, `graph.edit_version`,** with two kinds. `graph.edit` stands at 5,874 of the 6,000 bytes an agent is given, and
  no rule was dropped to make room. It has no proposal form, so an agent whose writes are proposals does not call it.
- **A variant is a copy the drive makes.** `files.copy` names the content the server holds, as a restore does (D-81): no byte is
  sent, so a film is as quick as a line, and what the map may send in a `files.put` is no limit. It never waits in the
  queue, never writes over a file, takes the newest content the server has, and is not made while this device has changes of the
  file that were not sent. `files.put` and `files.move` are as they were.
- **It holds what the file you stand on holds, beside the main file.** For a variant of a variant these are two files. The
  tie always leads to the main file, whichever was named: Rust follows it, so there is no chain. A main file that is gone is
  none, and what was its variant is one. The server files a new copy by itself, and where it was quicker than the tie, the tie is
  planned again over what it made; a copy that got no tie is said to be one, and is not called a variant.
- **A copy is no person's writing.** It gets no `keeper:written` (D-59), and one made from outside content is outside content.
- **A variant is no row only where its main file is one**, in the same folder or topic. One that lies elsewhere, whose main
  file is gone or is itself a variant, or that names its own variant as its main file has a row, so nothing leaves a list without a
  row that says so. The rule is one SQL condition (`river.rs`, `is_a_row`) that the stone, its counts, `graph.find`'s list and `graph.level`'s
  members share. The number on a row counts every variant, wherever it lies.
- **What is searched or filtered is found as itself**, so the words of a variant's name find it.
- **In Files and on the disk a variant is a file like any other.** The one row is the map's.
- **Where the drive does not know the names** (a profile older than version 3) there is no control for either: `can_name` and
  `can_vary` say so, read from the domain's own definitions.
- **An answer's schema says no `default`.** Nobody fills in an answer, and `graph.river` needed the room for the number of variants.
- **Known limits.** `Show on the map` for a variant leads to its folder, where its main file stands and it does not. The Files view makes
  no variant. Names and ties made offline show on the map once they are sent, as every edit does.
- **Refused:** a kind of `graph.edit`; a variant by downloading and sending the file; giving a refused name again without asking;
  folding variants in the Files view, which shows what is on the disk.
- **Status / owner:** decided and built 2026-12-24 for the graph-modules initiative, story E09 S3; the owner.

## D-91 — A device shares its figures as presence on the person's own drive, once a minute, and off at first

graph-modules E05 S3: what a computer uses can stand on the Devices stone of the person's others. How it looks:
[river.md](river.md).

- **Presence, and nothing else.** One document on the directory's key of the person's own drive (`dir:<domain>`): a version, a
  time, the figures. The server passes it on and keeps nothing, so there is no row, no event and no history, and it goes when the
  device's connection does. A real server takes it from a device as from an agent, since the key is one the device is registered on.
- **The drive is the person's own by D-86's rule**, a personal one that names them and nobody else, and `Hq` itself refuses any
  other, whoever asks. One that becomes a group's, or gets a second person, is left as soon as this device knows.
- **Off until its person switches it on there.** `device.share_figures` is kept in `wire/state.db` beside `companion.enabled`: no
  file, no account and no home document sets it, it never travels, and no program can change it. Off, nothing is measured for it.
- **Once in 60 seconds at most**, as long as the process that tells it runs. A new connection, or the switch turned off and on,
  waits for that turn too, so the figures may be missing for up to a minute. The replica clears the key with each new connection
  and says when it knows who is present; the figures wait for that. A document the replica was handed and has not sent yet when
  the switch is turned off goes out with the leave right behind it.
- **The process that holds the replicas tells it**: `keeperd`, or the app where it hosts the core. The read of the figures lives
  there now (`keeper-daemon`'s `device_figures`), and a phone links none of it. keeper's programs are one sum in the document: no
  process is named, and no file, no drive and no user.
- **Agents in that drive could hear it.** Their runtimes stand on the same key, and skip who is no instance of theirs. The switch
  says so where it is turned.
- **A device that fell silent is not told apart.** The server says only that the document is gone, so the stone says `Away, or no
  longer sharing`. One that told nothing since this keeper started `Shares no figures`, one whose document this keeper cannot
  read says that, and while this device has no connection of its own nothing is claimed of the others.
- **An age beside every figure**, by the clock of the device that measured it. A device that falls asleep stays until the server
  misses it, about two minutes.
- **The others' figures come with the status keeper streams already**, on the device by its client id, read once a second at most
  while anything moves on the socket. That status is keeper's window's alone: `hq.status` on the local socket has no devices.
- **Refused:** a row or a file of readings, which every device would sync for good; publishing again at once after each new
  connection, which a bad line would turn into many a minute; a farewell document that says why, which another device could miss.
- **Status / owner:** decided and built 2026-12-24 for the graph-modules initiative; the owner. Owed: a run on a Mac, whose
  `keeperd` links IOKit through `sysinfo` now (`docs/constraints-and-limitations.md`).

## D-92 — A place's rules are a node of the person's own, and the one thing in an answer that is no data

graph-modules E06 S5 (keeper-hq's planning tree): rules in an `AGENTS.md` are data to every reader keeper has. What a person
writes on a stone is their own instruction, and the context door hands it over as such. How to read them:
[river.md](river.md#a-places-rules).

- **One place, one node.** The first text makes a `Guidance` node, its content and its one scope edge in one change. Every
  later one is written on that node. Emptied, it is archived with its text and its edge, so one step brings it back, and rules
  written after that stand on the same node. Its title is `Rules of <place>`, given once.
- **What reaches other places is left alone.** A `Guidance` scoped to several places, or a second one on this place, is named
  beside the field and not changed there. Those of programs were proposals, so they are the person's own words too. Two
  devices that each wrote the first rules of a place without the server leave two nodes: both hold, one is shown, the
  other named, and taking one away and bringing it back leaves the other as it is.
- **Two operations of their own**, `graph.rules` and `graph.set_rules`. What `describe_operation` says of `graph.edit` stood 57
  bytes below its bound, and one more edit takes about 135. The edit exists there all the same (`set_rules`), so that
  `graph.propose` plans it; only its description is elsewhere.
- **A program's are proposed in every mode**, whatever they are written on: the gate asks nothing of the replica first.
- **8,000 characters, refused above that by Rust with what was typed left in the field.** So are rules that somebody else changed
  since they were read: the writer says what they said (`before`), as a saved document does. The dialog closes over unsaved
  text only when it is asked twice, and saving one drive's rules keeps what is typed for another.
- **A drive has room for 256 rules of 512 KiB**, which is what its server sends; above that nobody would get any. keeper refuses
  the text that would not fit.
- **No text becomes a rule by itself.** `AGENTS.md` is offered, read on that press, put behind what was typed, and saved by
  another press. No file is written.
- **The root's rules are its graph's root's**, also where the stone stands for the drive's folder, so they reach what lies beside
  that folder. The `AGENTS.md` offered there is the one at the top of the drive.
- **The replica's version 3 is version 2 and `rules`** (`contract-rules.md` of the epic). An older server refuses it with the same
  word as a device it does not admit. So keeper asks for version 2 next, and only a second refusal ends the lease. A replica
  that had rules came from a server that knows them: refused, it ends at once. Version 3 is asked for again when the link
  comes back, not at every pull. The files of both versions are the same bytes and are not fetched twice.
- **A set of rules that is not as agreed blocks the whole replica**, as approved memories do: this is the part that is obeyed.
- **The root's first, the nearest place's last, each once.** Where two differ the nearer one counts, as with nested `AGENTS.md`
  files. The longest way up decides, so that a place stands after all it lies in.
- **A topic holds the pages of its tag** (D-58, D-63), also where it has no rules itself and only leads on to the module it lies
  in; the folders it lies in are none of its pages, whatever their tags. The replica does not send which tag a topic defines,
  so the door asks this device's own rows. It asks them for the folder of a file too, since a file may have no node, or one
  that nothing holds. Both only choose among rules the server sent.
- **The text of a rule is what is obeyed, its title is a name.** A title is made of the place's, which a program may change and an
  import may bring, so the door calls it data like all else.
- **Beside one node or a text, and never cut.** A page of a file gives up to half of its 32 KiB to rules, and a map what is left of
  its 128 KiB. In a packet the names of the rules have to be there, and an excerpt may give way to them; their texts have the
  room that is left then, and never cost a source. The nearest place's go in first. What does not fit is named by title and
  place, and that place's own page has room for it.
- **A search says none**, for it gives no text. `context_query` and a map without a root say none either.
- **An empty list means that there are none; no list, that nobody can tell**: an older server, or a file that stands nowhere.
- **A proposed text of a node is shown whole in Settings**, no longer folded after 512 characters: what is approved there may be a
  rule.
- **Known limits.** Rules written without the server and refused later, because another device was first, are gone from the
  queue like every such edit: keeper says that something else was there first, and not what they said. A server that refuses version 3 for
  another reason than its age is taken for an older one, and the door goes on without rules.
- **Not yet:** the rules of a drive of several people reach no agent (the epic's open question), and the stone does not show that
  it has rules before somebody opens them. A new person's drive gets none.
- **Refused:** more kinds of rules than text; writing the text back into `AGENTS.md`; a member of its own in `graph.view_node`,
  where an agent would read rules as data beside a node's properties.
- **Status / owner:** decided and built 2026-12-24 for the graph-modules initiative; the owner decided that rules live on the map.

## D-93 — A place in a program is added and opened like any address, where the drive's server takes one

graph-modules E07 S5: a person puts `obsidian://open?vault=a` on a place of the map, and its node opens that program there.
The kind is D-79's, the way out and the question D-89's, the adding D-83's.

- **The drive's server says whether it takes one**, and nothing else does: `program_locators` in the domain's entry of
  `GET /databases`, kept with the view of the person's domains as it was last read, so it holds offline too. It is asked
  at each edit, a proposal's as well. Nothing known, another value or no server is no. Then `graph.edit` refuses with one
  sentence and makes nothing, because an older keeper's map of that drive would stop at the node (D-79).
- **`accounts.domains` says it as `programLocators`**, for yes alone. The map asks it when a stone's menu is opened and
  when the dialog is, not while it draws. The menu says `Add an address to …` where one of the stone's drives takes them; the
  dialog goes by the drive that is picked, and says of a program's address there that the drive takes web addresses alone.
  Where it could not be read the dialog says nothing of it, and the edit does. The map's own window may ask it too: it is one
  more read of `DETACHED_READS` in `window_gate.rs`, of what this device knows of the person's drives.
- **What is written is what will be opened.** The contract takes no space, `"`, `'`, `\` and `@` in such an address. The
  dialog writes them as escapes, as it does letters beyond ASCII, and shows what will be kept before it is added. Rust
  judges that text by the contract's grammar and adds nothing to it. It is never decoded, neither for the question nor on
  the way to the program. A web address is not changed in this way: Rust says what to encode, as before.
- **A scheme goes in small letters.** `Obsidian://` is refused with that reason and not turned into `obsidian://`, since
  the text that was checked would be another than the one that was typed.
- **A pasted `scheme://…` is offered on a stone**, with spaces in it too. One without `//`, as `zotero:select`, is not,
  because much that is copied looks like one, `std::env` for example. It is added in the dialog.
- **The question names the program**, by what the system calls it: GIO's name of the application on Linux, on macOS the name
  of the file Launch Services answers for the scheme. Where the system does not tell, the question says the scheme alone,
  as before. The other kinds that go to a program have the name too. A path has none.
- **The grammar is asked again at each opening**, in Rust. A node from a replica whose scheme this build refuses has its
  address and `Copy`, whatever was allowed or agreed to. The page offers the press by the scheme and the signs alone; where
  a name in the address holds a sign-in, Rust opens nothing and the card says that.
- **keeper's own second scheme is refused by keeper.** `dev.tgorka.keeper` brings a sign-in back to it, and the contract's list has
  `keeper` alone. Neither is added or opened; a test reads both from the application's configuration. The contract could
  take the second one into its list, so that the server refuses it as well.
- **A sentence quotes a parameter's name only when it is a plain one.** In `ab:me:word,token=x` the name has the word in it.
- **`Always on this computer` is the scheme's**, whichever kind of node has it. No scheme belongs to two kinds: the
  contract refuses a program those of the others.
- **Refused:** guessing that `localhost:3000` was meant as a web page, since the contract takes `localhost` for a scheme:
  the dialog says instead what it will open in; a list of known programs, for the reason in D-79; asking the server at the
  moment of the edit, which would leave a person offline without an answer.
- **Known limits.** `graph.apply` and `graph.enqueue` take a whole change and do not look at the drive's word: the server
  refuses it there. A drive whose server stops taking the kind keeps the nodes it has. macOS may itself encode a sign such as
  `{` on the way to the program. A phone opens none of these.
- **Status / owner:** decided and built 2026-12-24 for the graph-modules initiative; the owner. The macOS half of the shell
  is compiled by CI's macOS job alone.

## D-94 — A log is read in keeper's own window alone, and every other door to it is closed

graph-modules E05 S5: the stone `logs` lists the person's devices with the age of each log, and opens one as its newest 500
lines. This device's comes from its file; another's is what it sent into the drive `.keeper-logs` of the person's own domain
(story 121.2), fetched when it is opened. How it looks: [river.md](river.md).

- **Two commands, and only the app's window has them:** `logs_list` says which logs there are, `log_read` answers the lines of
  one. They are in no other window's list and ask who calls them. In daemon mode the window asks `keeperd` for the same over
  its own pair (`logs_sent`, `log_fetch`), which no program reaches. They name a device, never a path.
- **Only in a drive that is the person's own by D-86's rule:** a personal one that names them and nobody else. Rust decides that
  before anything is opened; the stone goes by the same rule, so a node `logs` of any other drive is a plain folder. Devices
  goes by that rule too, Tokens (D-87) by the drive's kind alone.
- **The drive for logs is nobody else's to see.** Until now it stood in Files, in the Sync stone and in `files.drives`, and
  `files.get` gave an agent on the local socket the log in it. Now `Files::without_logs` leaves it out for every caller of a
  `files.*` operation, for the text a level of the graph reads of a file, and for the windows' reads of a file by its id
  (`files_readonly_get`, `_text`, `_bytes`, `keeper-hq-file://`). The Files view and Sync list `Files::person_drives`. The search left
  it out of its answers already and now keeps no line of a log in its index either. `keeper-cli`'s own verbs are over the same
  closed files. The daily send and *Send log now* are as they were.
- **`graph.level` says that there are logs and how old they are**, in a part of `activity` that stands in the person's own
  domain alone (`stands_in`): how many devices sent one, and when. No line and no device's name. What the part of sync lists as
  waiting for the server says `a log` for one.
- **Every line passes `log_upload::bundle`**, this device's and another's, which masked its own before: an older keeper may have
  known less of what a secret looks like.
- **The lines are text.** They are drawn as one text, held by the opened viewer alone, and read again only when the person asks.
  The stone reads times and never a line.
- **The name comes from the list of devices**, by the client that the log's record (`settings_devices`) names. A log whose device is not in
  the list goes by the name in its record.
- **What is not known is said:** a device whose log is not there `No log was sent`, and `Not known` while the drive's rows are
  not on this device, or a log's record is not.
- **What Settings › About said of the log was old:** it names the person's own drive now, as the stone does, and no repository, to
  which no device sends since 121.4.
- **Refused:** the drive among the read-only roots, from which every other reader of roots would have it; an operation of the
  catalogue for the person alone, whose door would be one more to hold closed; the lines in the graph's level; colouring lines by
  their level, which would read a text that others may have written.
- **Known limits.** That a log was sent, by which record and how large it was, stands in the domain's own history
  (`files.history`) as every change does; its content does not. A program that runs as the person can read this device's log file
  itself, as it can any file of theirs. A folder that somebody chose for the drive while Files still listed it stays on the disk
  as it is; keeper counts it among its drives no more. In daemon mode *Send log now* is still refused, as in Settings (121.2 sends in
  embedded mode). It says `Sent` also of a log that only waits for the server, which is then not sent, since its file is gone by
  then: older than this story, which does not change when a log is sent.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner. The macOS half is compiled by CI's
  macOS job alone.

## D-95 — Two texts of one file are one entry until a person chooses, and the runner does what they chose

graph-modules E12 S4: a conflict of D-88 as a person settles it, for any connection whose runner keeps the source's text beside
the file (`<stem>.outside.<ext>`). How it looks: [connections.md](connections.md#two-texts-of-one-file).

- **keeper writes neither text.** A choice is an `asked` run with `resolve`, one a choice, through the queue *Sync now* uses. It
  may be asked for while another run is open, which began without knowing of it; the runner takes one after the other. A second
  choice for the same file is refused until the first one ended.
- **What became of it is read from the jobs**, and from nothing kept here: where the run is and whose; the sentence of one that
  failed after the last result; and of one that ended well with the conflict still in it, what the runner said it left, or that one
  of the texts changed. So every device says the same, and a choice made without a link is told as on its way.
- **What a text from outside is, one function says** (`keeper_ports::outside`), for the listing, the map, `graph.find`, the search and
  the counts. It lies below the folder of a connection that can go both ways, for only such a runner keeps both texts
  (`Provider::goes_both_ways`); the file it is named after lies beside it; and **nobody the directory names wrote it last**. A runner
  is a tool and stands in no directory. While the directory is not on the device, no file is one. A name alone would hide what
  somebody called so, and a `click.outside.ts` of a repository.
- **`files.ls` still lists it**, with `outside_of`. The runner finds its own text by that listing and would bring it again and again.
  The folder a person sees leaves it out and marks the file.
- **The search finds the pair as one**: the text's home in the index is the file's node, or the file, and so is the home of a node the
  import made of it. The map takes that node out of what a folder lists and counts, by the drive's files that have a node, and only
  where the drive has such a folder. The index looks again when the directory or a connection changes, though no file did.
- **One comparison.** `files.compare` takes `to_entry`, for the outside text is a version of another entry. `file-versions.tsx`
  draws it with words of its own (`compared-words.ts`): of the two neither is older.
- **The text that was not chosen is read from where it lies.** Is the one here kept, the runner removes the outside entry, and its
  versions stay with that entry. `files.versions` tells them as `outside`: what a tool brought under the name a text beside this
  file has, wherever the file was, since the file came, and what it never held itself. So a version of a removed file can be
  read by its entry; the server granted that already. It is not restored from there: it is no version of the file, and *Keep the
  outside one* was the way.
- **Where a file is from** is told by its own head or by the last run that listed it, never by its folder: a person may put a file
  of their own there. An address counts only at `https://` and `google.com`, since a head may be anybody's words; so *Open the original*
  asks nothing, as no web link does (D-89).
- **`Edits are sent` is held to what the runner sends**: a presentation, a form and a sheet's `.csv` stay here though `direction` is
  `both`, and it says so.
- **A file's own window may ask where the file is from and send a choice** (`connection_origin`, `connection_keep`). It may save that
  file already. What the drives follow and a change of it stay in the app's window, and no operation of the catalogue does any of
  this: an agent chooses no text.
- **Without the text beside it** a choice is offered only where the runner acts on one: for Google's files, the outside one where a
  file was changed here alone, and for contacts whose edits go back. A calendar's runs act on none.
- **An address is refused where a browser would read it otherwise** (`\`, `@`, a space), since *Open the original* asks nothing.
- **Refused:** hiding by the name; keeping a list of pairs from the runs' results, which are cut at 15 KB and gone after two months;
  a copy of the outside text among the file's own versions, which keeper would have to write; a second comparison.
- **Known limits.** A Google document called `Plan.outside` beside one called `Plan` counts as its text, and so does a file of such a
  name by somebody who left the drive: nothing on a device tells them apart. The view of a notes vault reads its folder and lists such
  a text as a note. A runner's text that a person edited is theirs and is listed. A conflict the runner cut from its result has no
  row, though the file shows both under *Versions*. Under *From outside* a text a person did choose may stand too, where it came into
  the file with lines of their own.
- **Status / owner:** decided and built 2026-12-24 for the graph-modules initiative, story E12 S4.

## D-96 — A collection leaves as an OKF 0.3 bundle, written by the person's own window into a folder outside every drive

graph-modules E06 S6 (keeper-hq's planning tree): `graph.export` writes a folder, a topic or a module with everything below it as a
bundle of [OKF 0.3](https://github.com/open-knowledge-format/open-knowledge-format/blob/main/SPEC.md). It is a copy for
others. What is in it and where: [river.md](river.md#a-bundle).

- **No program reaches it.** Its class is `decide`, which no door knows: the socket, MCP and the browser get the bytes of an
  unknown operation. The command line runs the same module in its own process and an agent may run it, so the module answers it the
  same (`at_the_window`), before it looks at anything. The verb stands in the catalogue and never does anything.
- **It reads the drive and writes into the folder the person chose.** That folder has to be there, be empty and lie in no drive. A
  drive's folder is known by the mark keeper keeps in it, on any way up from where the folder really lies, so a link into a
  drive is no way in. It is looked at again before the first file is written, and takes one export at a time. Everything is written
  through the folder's own descriptor: no link in it is followed, and nothing that has a name already is written over, whoever put
  it there meanwhile. Then the export stops.
- **Only a drive that is wholly on this device is exported**, its map and its list of files: what has not arrived could not even be
  named. A file's bytes may still be on the server; one that cannot be had is left out and named.
- **A name from a title is made plain first**: one step, not hidden, and without the signs a disk may refuse. It never takes the name
  of a file of the drive. The second of a name is numbered, and the answer says so.
- **The node's word goes first** (D-75), a description somebody took off included; what it does not say is the file's own. A
  `private` tag in the file counts, as everywhere.
- **The text is the file's, byte for byte, and the block is always keeper's own writing.** keeper reads blocks that are no YAML for
  others (`description: Note: this`), and a bundle is conformant only when each block parses. A value stays the value, a number with
  its digits; a comment in a block does not come along. A block keeper cannot read either stays at the top of the text, and the
  answer says so.
- **A file stands where it lies in its drive**, also where the map holds it elsewhere, for the links in the texts cannot be changed. A
  path in the block is written anew where it would lead somewhere else, and one to something outside the bundle so that it leads
  out of it, with no name of a folder it did not have. A link the text no longer makes is said beside it. A key of OKF in a shape
  its reader makes nothing of is kept as `x-keeper-file-<key>`.
- **A relation leaves as a path under `x-keeper-` and its name**, a variant with `x-keeper-variant-of` its main file (D-90). What
  lies outside the collection was not chosen: a relation to it is counted and not named.
- **A place's rules are a page of their place, with `type: Guidance`** (D-92). OKF 0.3 has a place for them: it registers no
  types, and a reader takes one it does not know for a page like any other. So to somebody else's agent they are data, as they
  should be, and to whoever reads the bundle back they are what they were.
- **A person's check is only one the graph calls current.** Any program can write `human:` into a file. What a file says of a
  person's check, and every check older than the last change, is kept under `x-keeper-verified`, which gives a page no trust.
- **What a model wrote says so.** `generated` says who made the text of a page, so it names the model where that is the page's text,
  as in a folder's overview. Where a model wrote the title or the sentence of somebody's page, `x-keeper-generated` says it: the
  page stays its author's, and the checks of it hold.
- **What came from outside goes along and says `x-keeper-outside: true`.** A file that is no text says it on a page beside it, which
  is also where its tags and relations stand. Whatever lies in a folder the map marks so is outside content too. A note of the
  person's own in an inbox is no such thing only while this device holds every step of its history (D-59).
- **A folder's overview is a page of type `Overview`**, which also has the folder's tags and relations; its title and sentence are
  in the listing above it.
- **Private pages go along only when the person says so** ([D-99](#d-99--the-export-of-a-place-asks-whether-what-is-private-goes-along)). As built first they always did.
- **The graph module asks for OKF by a port**, which the composition behind keeper's window answers, as it does for what a document
  says (`document_facts.rs`): a module links no legacy crate (`check:module-edges`). A composition without it has no export.
- **It answers in steps.** A call of the window ends after two minutes and an export may take longer, so each answer says how far it
  is, and the next call asks for the same `run`. Closing the dialog does not stop it.
- **The listing at the root is written last**, so a folder without it holds no whole bundle. One that stopped says how many pages
  and files stand there; each of them is whole. Nothing is cleaned up.
- **Known limits.** A link that starts at the drive's root (`/notes/a.md`) leads elsewhere in a bundle made of a part of the drive;
  it stands in the text and stays. Names of versions, the order a person gave and the map's own settings stay behind. A drive's
  own `index.md` and `log.md` without a node are left out and named. Topics bring what the drive's server knows of tags, not a tag
  still waiting on this device. On macOS the folder has to be one keeper may write in.
- **Refused:** a cleaned-up folder after a stop; a bundle written into a drive; an archive file instead of a folder; leaving out
  what is from outside without being asked to.
- **Status / owner:** decided and built 2026-12-24 for the graph-modules initiative, story E06 S6; the owner.

## D-97 — Old versions go only by one press in keeper's own window, asked once in full words

graph-modules E09 S5, over the rule of D-76 and the server's half (keeper-hq 9.4). It is the one act of keeper that
nothing undoes, so it has the plainest page. How it looks: [river.md](river.md).

- **A page, not a row.** *Old versions* is a module of its own, `versions`, on a node under `settings` or on a stone of its own.
  Its stone has a line for each drive, and a line opens the drive's page in the frame of `node/open/v1` (D-77). The numbers
  stand first, then the setting and whose it is, then the versions, and the button last, always in sight.
- **The same setting stands on the stones of `media` and `recordings`**, by the slot `node/settings/v1` (D-70): the days and which
  files, for each drive of the stone, with whose document says it. `media` got a view for it, only where a drive has that node.
- **What may go is what the server says.** `files.old_versions` answers its numbers, its list in its order, and its own time. A
  date is counted from that time and never from this device's clock. keeper joins a file's name to each version and works
  out nothing else. While nobody looks no server is asked, for it judges every version anew each time.
- **A server from before the question is an answer, not an error** (`known: false`): old versions are kept for ever there. One that
  cannot be reached says nothing, and then there is the setting as this device's documents have it, and no button.
- **The question names what will be sent.** The press asks the server anew; the number, the size and the setting it answers,
  its folders too, stand in the question, and the start carries that very setting. The question also says that the server
  goes on by it. Escape and *Keep them* take it back. The answer stands where the button stood, so for half a second a press
  counts for nothing: it was the second of two quick ones. After the answer the server is asked once more, and where
  another number or size may go by then the question is put anew.
- **A setting that moved starts nothing**, at three places: the page compares after each press, Rust asks the server right before it
  sends, and the server judges. The new list stands there with the reason, and nothing is sent again without a new
  press and a new question. Nor can it be started while the person's own change of the setting is on its way: the server
  would remove by the one before it.
- **Not known is not *for ever*.** A drive whose documents, or whose organisation's, are not on this device says so.
- **It never waits.** Without the server nothing is sent and nothing is kept to be sent. When it was sent and nobody answered,
  keeper says that it cannot tell, and the page read again does. Once it is started, the open page looks every minute until nothing
  is due any more.
- **Nothing due, nothing to start.** The server would take a start with an empty list. The owner is to have seen what goes.
- **No program starts it, by any door.** `files.start_removal` is a decision, so the socket, MCP and the browser's door do not know it
  (INV-3). The command line runs as the person in its own process and may be an agent's, so the files module answers
  there, too, that there is no such operation, unless the composition is the one with keeper's window in front of it. A node's
  own window and the messages window are refused it, and so is a background service that was not asked by the window. The
  setting itself is no operation at all: a command of the window's, as what the search leaves out is (D-60).
- **The owner writes one document, whole**, `drive/versions.toml`, over what they were shown. The general domain's is shown and never written.
  Whether a person is an owner no device is told: as with connections (D-88) the controls are there until the server refused
  once, and from then on the setting is only shown, with who may change it.
- **A removed version keeps its row.** `files.versions` joins when it went, from the same query, for the history does not say. The row
  says who, when, how large and `Content removed on …`, and has nothing to press. If that cannot be asked the list stands
  without it.
- **A restore of one is answered, not refused**: `removed`, with when. keeper asks before it touches anything, for the mark that a note is its
  person's own goes first and does not come back (D-59); what goes in that very moment the server refuses by itself.
- **Left for later:** taking the drive's own document away, so that it goes by the organisation's again; a way from a row of the list to
  its file; and what `graph.level` tells an agent of this setting.
- **Refused:** a start for a part of the list, which the contract does not have; numbers kept from an earlier look; a second question, which
  people learn to press through.
- **Status / owner:** decided and built 2026-12-24 for the graph-modules initiative, story E09 S5; the owner. No start was sent to
  a deployed server: the first on a live drive is the owner's own press.

## D-98 — An agent on the socket gets the text of a file, in its person's own drive alone, with whose text it is

Owner, 2026-12-23, of what waits in a drive's `inbox`: agents need not find it in the index, the embeddings or the map before it is
filed, "but they may have access to the files themselves once they are synced". An agent beside a node (`keeper-cli serve`) runs in
another container, where the path that `files.get` answers opens nothing. `files.text` answers the text. How it is asked:
[local-api.md](local-api.md#the-text-of-a-file-filestext).

- **Only in a drive that is the person's own by D-86's rule**, a personal one that names them and nobody else. A group's domain is
  read through the socket (D-52), and there it is refused with a reason: other people's files are not handed out whole by a new door. The
  composition says whose a domain is (`keeper_accounts::own_now`), and where none says it, it is nobody's. For an off-by-default
  exception covering a group's inbox on `keeper-cli serve` alone, see
  [D-103](#d-103--a-node-may-opt-in-to-reading-a-groups-inbox-through-filestext-always-as-outside-content).
- **Over `Files::get`**, so its label, its budget and its cache count. What a file's text is, and when there is none, one function says
  (`read_text`), for this and for the levels of the graph. The devices' logs are closed to it as to every operation (D-94).
- **It never answers an empty text for one that is not there.** No text by type or by bytes, over 2 MiB, not to be had now: each is a
  state with a sentence. An error's own words do not leave this device, for they may name an address, so what a program is to know stands in
  the answer. Nothing is fetched to learn the first two.
- **A page is of one version.** The cursor names the revision, and where the file has another by then the page is refused, or two halves of
  two texts would read like one. The MCP door's own cut of a long page is held to that too: its cursor knows the text it is of.
- **Whose text it is, by the one rule** (D-59, `keeper_files_api::outside`, and `connections::untrusted`), in a field and in a sentence.
  Who wrote a note in `inbox` is asked of the server, since no device holds a drive's history: out of its reach every file there is
  outside content. The drive's `_drive.toml` is fetched where it never was. A connection's document that cannot be read may bring any folder, so
  then every file is outside content. So is every file while the drive or the map is still on its way here, for a rule may be missing. So is what
  the map marks, as in a bundle (D-96), but for the mark of a folder in a zone, where the path decides and who wrote the file.
- **It changes nothing.** Unlike the other operations of files it sends nothing that waits and runs no round. The context door and
  `--writes` are as they were.
- **It pages itself, with no page size the MCP door could cut to ten**, as `notes.read` does. A longer page is cut there by its own cursor.
- **It is reached wherever `files.get` is**, the browser door among it, which is off at first.
- **Refused:** the bytes of a file that is no text; the person's own files in a group's drive; opening the context door to what waits in `inbox`.
- **Known limits.** An agent that follows what a text tells it is held back by the word on that text and by the write mode, and by nothing else.
  A page of a large text reads the whole file anew.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-99 — The export of a place asks whether what is private goes along

Owner, 2026-12-23, of the bundles of D-96, which took private pages along and counted them: they want to be asked. How it looks:
[river.md](river.md#a-bundle).

- **The first press looks, and writes nothing** (`look`). Does the place hold what is private, the dialog says how many, with one choice that
  starts at leaving it out, and the next press writes. Where nothing is private the export goes on by itself, and nothing is asked or shown.
  It takes a press, since a page may say it is private in its own text alone: every page is read for it, and may have to be fetched.
- **What the caller sends decides, and it says nothing by leaving it out**: without `private` they stay behind. A page that became private
  after the look is left out as well.
- **Private is what has the tag `private`, or one below it,** by its node or by its own text (D-75), **and all that lies in a folder that has it**, one of
  the bundle or one of the drive above the place. Its overview names a folder, and a listing would name what is in it. A search setting goes the other
  way (D-60: a tag leaves out what has it), for there a person writes the folder in a line of its own.
- **Left out is not written, not led to and not named.** The other listings, relations and path fields of pages do without it, what the map
  calls private is not even fetched, and what the report names of such a thing otherwise, as a name that was taken or a file that is
  gone, it does not name. The root's `index.md` says how many there are (`x-keeper-left-out`), for whoever reads the bundle, and so does the
  report.
- **A place that is private, by itself or by a folder above it, is not exported without it.** Nothing would be left, and that is what the dialog says.
- **Counted once**: a file and the page beside it are one. `private` in the answer now counts files too, and what is private by its folder.
- **A second quick press counts for nothing** once the question stands there, as in D-97: it was for the button before it.
- **Known limits.** The text of another page stays as its author wrote it (D-96), so a link in it to a private page stays and leads nowhere, and
  so does what an overview says of one, and a path under a key of a page's block that OKF does not know. Where a private page has the name another one
  asks for, that one is numbered, and the report does not say why. A page that cannot be had cannot say that it is private: it is not in the
  bundle, and the report names it.
- **Refused:** a look when the dialog opens, which would fetch a place nobody asked to export; keeping the choice for the next time.
- **Status / owner:** decided and built 2026-12-23 for the graph-modules initiative; the owner.

## D-100 — A folder moved elsewhere is moved here whole, and a device's roles and rules follow it

Owner, 2026-12-24, before the drives' folders get their new names on a server (`hq-okf shape`). Up to then a device followed a moved folder file by
file, and what named the folder by its path went on naming the old one. Tried on such a renaming: whatever keeper does not send, a `.DS_Store` or
the notes' own index, stayed behind and brought the whole old tree back to the drive as empty folders, and every file kept here by a rule with an
old name left the disk at once.

- **The folder on the disk is renamed whole**, with all that is in it: what keeper does not send, and what the person has not sent yet. A new file and
  an edit made while away go up at the new place, and a file deleted or renamed while away is that there too.
- **Only a folder keeper knows as that entry**, by its device and inode, and that still lies where a pass last found it (`folder_places`). One the
  person moved here themselves is theirs, and write-back sends it as before. Nothing is renamed over anything, through a link or into keeper's
  own folder.
- **What stays on this device stays on it.** A session's workspace goes along where it is a workspace at the new place too. Where it would be a folder
  like any other, for its session left the sessions folder or that folder's role could not follow, the folder is not renamed whole and
  the workspace stays behind. A sessions folder of before is remembered (`former_zones`), and what a workspace still holds there is not sent
  either, while the drive has a sessions folder. So a folder that was named by mistake keeps what lies in it as `active/<name>/workspace` on the device.
- **From the top down, each in its turn.** A folder that goes into one still on its way, or that takes a name another is about to leave, waits.
  What cannot be renamed whole, for its new name is taken here or the volume has no identities, is followed file by file; a file waits for its place
  too, and of files that wait for each other in a ring one steps aside. Which ones do is written down first, so a cut in that moment is mended by
  the next start, and an edit made in it goes with the file.
- **What a pass sends is what it walked.** Another thread may follow the drive while a pass is on its way. A file that is not the one the walk found, whose
  entry lies elsewhere by now, or that is known by its identity to be another entry's of the drive is not sent; the next pass looks again. Before, such a
  file could be sent as the other's new content. Neither does a file that was new to the walk replace one that came to the drive under its name
  meanwhile. One that has another place in the drive now, which this disk cannot give it, is named on the folder's card and holds back nothing else.
- **A drive's roles and its pin rules are of folders and not of names.** A round remembers which entry each of them stood for, and where it lay
  (`named_places`), and writes the new path when the entry lies or is called otherwise, whoever did it. It is asked before the pins are fetched and before
  anything is let go of.
- **What keeps its old name:** a place whose folder was deleted or went to another drive, a rule whose new path a glob would read as a pattern, and
  all roles of a drive while two of them would lie in one another. What the person chooses, in that moment or later, stands: it means the folder that
  is there now, and not the one that was there once.
- **Who reads a drive by its roles looks again**: the window does when the held drives differ, with the background service and without.
- **Known limits.** One that gets this version after the folders were moved has nothing remembered: its roles are set by hand. Of two folders that
  changed places, and of one whose new name is taken here, what is not on the drive stays behind, and an edit not sent yet stays with the name. A crash
  between a folder's renaming and its record heals unless the folder is moved once more before the next start. The device's own settings file names the new roles from its next save on.
- **Refused:** moving a role's own path by matching names; leaving out of the drive an empty folder that only looks like an old one.
- **Status / owner:** decided and built 2026-12-24, asked for by the graph-modules initiative; the owner.

## D-101 — File and node metadata live on standard `keeper:` properties (OKF profile version 6)

Owner, 2026-12-24: rather than storing inferred file metadata (MIME type, creation and modification timestamps, byte size,
author, and structured media/document attributes) under ad-hoc unreserved keys, promote them to official names in OKF
profile version 6 so every client, query, and server check validates them uniformly.

- **Six optional node properties added in profile version 6** (`syncular/okf-profile.json`, `keeper-graph-protocol::okf`):
  `keeper:mime` (`Resource`, canonical lowercase RFC 6838 `type/subtype`, ≤ 128 bytes), `keeper:created_at` and
  `keeper:modified_at` (any kind, strict RFC 3339 with uppercase `T`/`Z` and valid calendar date, ≤ 64 bytes),
  `keeper:size` (`Resource`, safe non-negative integer bytes), `keeper:author` (any kind, non-empty trimmed UTF-8 string
  without control, BOM, or line/paragraph separator characters, ≤ 512 bytes), and `keeper:meta` (`Resource` or
  `Collection`, KG1-valid JSON object that is not a `$ref` wrapper, ≤ 16,384 canonical bytes, for additional structured
  metadata).
- **Backward compatibility:** every version 1–5 name stays in its exact order and definition (differing only in
  `schema.version`), so upgrading a domain from profile version 5 to 6 appends only the six new `Vocabulary` nodes.
- **Note dates:** `graph.notes` prefers a valid `keeper:created_at` when present and falls back to `okf:extra.created`
  and file history, preserving existing vaults and notes without rewriting a byte of any Markdown file.
- **Pure contract validation:** `keeper-graph-protocol` keeps zero extra crate dependencies (`check:graph-protocol-lean`);
  RFC 3339 date/leap-year validation is pure standard Rust mirrored identically in server TypeScript and pinned by
  `syncular/okf-profile.vectors.json`.
- **Refused:** arbitrary parameters on `keeper:mime` (such as `; charset=utf-8`), timestamps without an explicit timezone
  or with invalid calendar dates, negative or fractional `keeper:size`, control-character, BOM, line-separator, or padded
  `keeper:author`, and non-object, `$ref`-wrapped, KG1-invalid, or oversized `keeper:meta`.
- **Status / owner:** decided and built 2026-12-24; the owner.

## D-102 — keeper's background service signs the device in itself, and the window and it share the account's one session under one lock

Seen on 2026-12-24: a desktop whose keeper runs as a background service lost its agents server seven days after its last sign-in, to the
second, and signing in again in the window did not bring it back. The service was built with no account, and in daemon mode the window builds
no agents server, so nobody renewed the device's sign-in and nobody adopted the lapsed device.

- **The service has the account, by core's rules.** `keeperd` gives its `Hq` the same `OrgAccount` the window gives its own: the descriptor from
  `~/.keeper/account.toml`, and the session from the secret store. When to sign in, to whom, under which client id and when to renew stays one
  set of rules, in `keeper_hq_client::signin`. The descriptor is read anew at every question, for a session read under one from before the person set
  up another account would be deleted as somebody else's.
- **Signing a person in and out stays the window's.** It opens the browser, writes the descriptor and the session, and then says so to the service over their
  pair (`hq_account_changed`), at a sign-in, a sign-out, *Forget this account*, and once whenever it attaches, for a word that was lost. The service considers the sign-in at
  once, and a renewal that waited because nobody was signed in looks again.
- **One session, two processes, one writer at a time.** A refresh token is good once, and one sent twice ends the sign-in at the provider. So whoever
  refreshes, replaces or deletes the session holds two locks: its own process's, as before, and the operating system's on
  `<data dir>/account/session.lock` (`forge.lock` for the forge's). It reads the session only once it has both, stores the new refresh token before it uses the
  new access token, and then lets go. The lock ends with the process that has it, so a crash leaves none behind. The files are empty and are never deleted. One that
  cannot be had within six minutes refuses a refresh, which is tried again later; a sign-in and a sign-out go on without it, for they replace what is stored whatever it is.
  Only a hold can write or delete the session in keeper's code (`Held`), and what a keychain refuses is offered to it again for a few seconds. Reading writes nothing either: in daemon mode the window
  answers a copy in the session keyring where it is, and does not move it to the Secret Service as it does with other secrets.
  Only macOS and Linux lock a file: elsewhere keeper is one process, and iOS ends an app that it suspends with a file locked in its shared container.
- **Nothing remembered.** The window keeps what it once read from the keychain for its whole life. Not the account's items in daemon mode:
  the service may have spent what it remembers.
- **What was sent is finished.** The provider retires the old token when it is asked, so what it answers is stored even when whoever asked is
  gone by then: another account, or a restart. The service's stop and the app's quit, close and restart wait up to five seconds for that and for an adoption on its way, whose answer is the device's
  new credential, and from then on nothing more is refreshed or asked for. For the app that is its very last event, for a Mac's own Quit asks for no exit first.
- **What decided nothing is tried again by itself**, after half a minute and then ever later, up to six hours: a service starts before the network does, and nobody
  asks it again. A keyring that does not answer counts as that, and no longer as *signed out*. While nobody answered, Settings says so and shows no code field. A *new* device whose
  answer never came is not asked for again by itself, for the server may have made one already. Somebody who signs in while another's request is on its way is tried when that one is refused.
- **The credential's record needs no store of its own.** An adoption writes the server's keychain item, which is the one a pairing writes and which a renewal has always
  rewritten, and what the server lists, in `hq/`, which is the service's. Only a pairing by code writes an address to `keeper.db`, so that stays refused in daemon mode (D-4
  of story E05 S2).
- **The log says how an attempt ended, once**: refused with the server's code, signed out, no account, no sign-in at that server, or not now and why. No line has a token.
- **Signing out ends on the provider's own page.** keeper no longer names an address to come back to. It is optional, a provider refuses the whole page over one that is not
  registered for keeper, and keeper cannot know whether it is.
- **Refused:** a second reader of the session with rules of its own in the service; asking the window for a token, since the service has to do without one for weeks; a session of
  the service's own, which would take a second sign-in from the person.
- **Known limits.** Where neither a Secret Service nor a macOS keychain keeps the session, each login session's keyring is its own, and the service may not see what the window wrote; it then says
  that nobody is signed in. A keyring that is locked again between reading the session and storing the new one can leave the two with different copies. The lock
  belongs to a data directory and the keychain to the person, so two keepers with data directories of their own and one account are not kept apart. On macOS the keychain may ask
  whether the service may read what the app wrote; that was not run on a Mac. Where the lock's file cannot be made or locked, each process has its own lock alone, and the log says so. A refresh that takes the
  provider longer than an ending process waits is lost, and so is one whose answer cannot be read. So is one under way when the app is killed, by a signal at a logout for one, or crashes, or when a phone suspends it. Who holds the lock for more than
  six minutes, by a keychain's question nobody answers, may store its session after the person signed out without waiting for it, or over the one of somebody who signed in. While the keyring is locked at the service's start, the agents server is not open at all, and Settings shows it as without one, the code field included.
- **Status / owner:** decided and built 2026-12-24; the owner.

## D-103 — A node may opt in to reading a group's inbox through `files.text`, always as outside content

Owner, 2026-12-25, so the `inbox-triage` workflow can file what waits in a group's drive as well as in a person's own: D-98 refuses
`files.text` with `not_your_own` in every domain that is not its person's alone, so triage could read nothing on a group's drive.
The owner accepts that other members' unfiled inbox files reach the model when a node opts in; D-98's rule stays for everything else.
How it is switched on: [local-api.md](local-api.md#the-text-of-a-file-filestext).

- **Off by default, and set only by who starts `keeper-cli serve`.** `--group-inbox-text <domain>` (repeatable) names exact,
  validated group domains at start; absent means D-98's behaviour byte for byte. No operation, setting, wire call or MCP call can
  turn it on, change it or widen it. Naming the organisation's general domain is refused at start; naming a domain the node does not
  hold prints a warning and starts without crashing.
- **Only live files below the drive's inbox folder.** In a named group domain, `files.text` answers only for a live file under the
  drive's top-level `inbox/` or `00-inbox/` folder (`keeper_files_api::drive_file::is_an_inbox`, the one definition). The decision is
  made on the entry's real place in the synced tree at the time of reading, never on a path the caller sent: a file moved out of the
  inbox is refused `not_your_own` again, on the next page too, and look-alike folders (`inbox-old/`, `sub/inbox/`) and everything else
  in the group's domain stay refused `not_your_own` without fetching bytes. The person's own drive is unchanged.
- **Always outside content, whoever wrote it.** Text read under this exception always answers `outside_content: true` with the
  existing `read_as` sentence, even for a note the person wrote themselves in keeper.
- **`keeper-cli serve` alone.** The app's window, the daemon socket, the browser door, the context door and in-process CLI runs pass
  nothing and refuse every group domain as before. Writes and proposals are untouched.
- **Known limits.** Every program that can reach this `keeper-cli serve` node's socket — CLI clients, MCP doors, and any agent beside
  it — gets the text of that group's inbox files, not `inbox-triage` alone. A file in the inbox while another member is still editing
  it is readable until it is moved out.
- **Refused:** widening `files.text` to the rest of a group's drive; letting any wire or MCP caller opt in; allowing the general
  domain; letting a group's inbox file clear `outside_content`.
- **Status / owner:** decided and built 2026-12-25; the owner.
