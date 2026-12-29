# Constraints & Known Limitations

Honest list of what Keeper cannot do, should not do, or will find hard. Sources: the 2026-07
technical and market research reports in `_bmad-output/planning-artifacts/` and the PRD/brief
risk sections.

## Cannot do (hard blockers)

- **Beeper on-device chats are invisible.** Since Beeper's 2025 relaunch, networks connected
  via *on-device* connections in the official Beeper apps (WhatsApp, Signal, expanding) never
  reach Beeper's Matrix homeserver — no third-party Matrix client can see them. Keeper sees
  Matrix-native chats, Beeper *cloud* bridges, and bbctl self-hosted bridges. Parity for
  on-device networks = run your own mautrix bridges.
- **iMessage without your own Mac.** Every relay/spoof approach is dead (Beeper Mini
  precedent). Supported path: `beeper/platform-imessage` (MIT) running on the user's own Mac.
- **Cross-protocol server-side drafts.** Keeper is client-only; drafts live locally +
  mirrored to per-room Matrix account data, for rooms known to be unencrypted: account data is
  never end-to-end encrypted (`docs/messages.md`). A "draft bridge"/server app would be a separate
  project by design.

## Should not do (deliberate policy)

- **No AGPL code reuse.** Element Web/X, Cinny, gomuks, Fractal, Nheko, and mautrix bridges
  are study-only references. cargo-deny enforces an Apache/MIT-compatible dependency tree.
- **No hosted anything.** No relay servers, no credential custody, no hosted bridges — ToS
  and liability stay with the user, which is the project's legal posture.
  [deploy/companion-stack](../deploy/companion-stack/) provides self-hosting configs only
  (Synapse + mautrix bridges operated by the user; keeper hosts nothing).
- **No WhatsApp automation features** (bulk send, auto-reply) — ban-bait for bridge users.
- **No native VoIP implementation now.** MatrixRTC (MSC4143) is pre-spec and volatile;
  calls arrive post-MVP via the Element Call widget.
- **keeper's background service starts at login on macOS through a plain LaunchAgent, not
  `SMAppService`, and with no FFI** (story E03 S2; owner, 2026-12-20: "i dont have active apple
  developer program membership"). The Settings switch writes `~/Library/LaunchAgents/dev.tgorka.keeperd.plist`
  naming the `keeperd` beside the running `keeper` and runs `/bin/launchctl bootstrap`/`bootout`
  (`keeper-daemon/src/launchd.rs`): no `unsafe`, no Objective-C, no ServiceManagement framework.
  Measured on hesperia (macOS 27.0 26A428) with an ad-hoc scratch bundle: `SMAppService.agent` registers
  and runs without a team, but after a rebuild (a new cdhash) its `status` still reads `enabled` while
  `kickstart` ends `last exit reason = OS_REASON_CODESIGNING` — the registration pins the old signature,
  so every local ad-hoc rebuild would silently break login start. A plist names a path, launchd loads it
  at every login, and a rebuild in place keeps working. KD/AD-12's "registered with `SMAppService.agent`
  … through the shell crate's audited FFI" is superseded for this (spine amendment owed to the
  coordinator); there is no row in the audited FFI inventory below because there is no FFI. Without a
  Developer ID there is no notarisation either: a downloaded (quarantined) build meets Gatekeeper until
  it is built locally or `xattr -d com.apple.quarantine` is run on it.
- **Push on the iPhone needs the paid Apple Developer Program and a gateway you run.** D-35
  ended D-1's deferral: the build carries `aps-environment`, an App Group and the notification
  extension (Epic 98, story 98.1), and with a build signed by the owner's paid team and a Sygnal
  holding that team's APNs key, an agent's approval request and the owner's own agent's answer
  reach the locked phone, and nothing else shows; the homeserver still sends the gateway, and
  Apple, the id of every other message that would notify, and the phone discards it. keeper ships no gateway and never chooses one
  (D-1, D-4). A free Personal Team's build strips all three and has no push; it is what the owner
  installs until enrolment, and the device run that closes 98.1 is owed until then
  ([docs/ios.md](ios.md) § *Push*). No TestFlight.
- **What is in a drive's `temp` stays on its device.** The folder named `temp` at a drive's root, in any
  capitals, is left alone by write-back like a session's `workspace/`: nothing saved there goes up, the folder
  itself is not made in the drive, and the folder card names nothing in it. A put, a proposal or a Files pane
  upload into it is refused with a sentence, and a put still waiting when its folder becomes `temp` is taken out
  of the queue (`stays_here`) unless its bytes had already gone up. Rows a drive already holds under `temp` are
  left as they are: editing or removing their files on a device changes no row, and only a person's own rename,
  move or delete in keeper does. A file moved into `temp` from another folder keeps its row in that folder until it
  is edited in `temp`; then keeper no longer recognises it and deletes the old row, which can be reversed like any
  delete. A `temp` deeper down, a file named `temp` and `99-temp` are ordinary.

## Hard / risky (do with eyes open)

- **Beeper login (email code → JWT)** is a private, unversioned API ported from Apache-2.0
  bbctl. It can break without notice; isolated behind an auth-provider trait (AD-17).
- **WhatsApp via mautrix**: personal-use bridging rarely triggers bans, but ToS risk is real
  and sits with the user (risk-tier UI makes this explicit).
- **X/Twitter, Instagram/Messenger, LinkedIn** bridges are volatile (API lockdowns, Meta
  changes). Treated as best-effort tiers, never release gates.
- **matrix-rust-sdk 0.x churn**: breaking API changes every release; we track releases and
  pin exact versions.
- **Tauri mobile (iOS/iPad/Android)** shipped but is younger than desktop; the Rust core is
  the portable asset (AD-24), and an iOS walking-skeleton spike should happen early in the
  mobile phase.
- **The Live Activity is the repository's first Swift, and a second App ID on the free
  team** (Epic 65, Story 65.5, AD-194; `docs/decisions.md` D-14). ActivityKit has no
  Objective-C surface, so `objc2` cannot reach it and the island is a `@_cdecl` bridge in
  the app target plus a `KeeperIsland` widget-extension target in `gen/apple/project.yml`,
  compiled only on the Mac gate — the Linux host proves the Rust `extern` block and nothing
  else. On a free Personal Team the extension's bundle id `dev.tgorka.keeper.island` is a
  second App ID against the ~10-per-7-days budget with its own 7-day profile, and whether
  the automatic profile refuses it (`ActivityAuthorizationError.unentitled`) is proven only
  by the install on kalypso — Apple's capability table already mis-predicted Data Protection
  for this team (`docs/ios.md`, *Signing on a free Personal Team*, *Live Activity*). Until
  the install report and a photograph exist, DW-222 is open and the island is a design.
- **E-mail, AI-bot client, terminal client** are future-phase items tracked in the PRD's
  post-MVP section, not storied yet.

## RustSec waivers and maintenance follow-ups

Reviewed **2026-10-25**. The ends were set **2026-12-23**: 2027-01-31 for the updater's
`zip`, the sign-in's `rsa`, `crypto-bigint` and `curve25519-dalek`, so that somebody looks at them
again soon, and 2027-03-31 for what is only unmaintained; confirmed by the coordinating agent of the
companion initiative, the owner told. `zbus` was added on **2026-12-27**, also until 2027-03-31. `src-tauri/deny.toml` lists individual, dated waivers;
these are accepted limitations, not patched vulnerabilities. Run `bun run check:advisories`
after changing the dependency graph. New advisory IDs still fail.

- **RSA / RUSTSEC-2023-0071:** `keeper-core -> openidconnect 4.0.1 -> rsa 0.9.10`.
  No patched upstream release exists. Production verifies ID-token signatures using
  public keys; it does not perform RSA private-key operations. The direct `rsa`
  dependency and `CoreRsaPrivateSigningKey` generate/sign fixtures under `cfg(test)`.
  Follow-up: upgrade `openidconnect` when it adopts a fixed RSA implementation;
  reassess before introducing private-key signing/decryption in production.
- **ZIP / RUSTSEC-2026-0367, -0368, -0369:** `keeper-core` reads OOXML through
  `zip 9.7.0` (moved from 4.6.1 on 2026-11-18). The waivers remain for
  `keeper -> tauri-plugin-updater 2.10.1 -> zip 4.6.1`, a `cfg(target_os = "windows")`
  dependency; fixes require 9.0.0.
  **RUSTSEC-2026-0545 and -0548 are cleared for `keeper-core` and every crate that links
  it, keeper-hq included.** They are fixed in `zip >= 9.0.0` and `>= 9.0.5`; the same
  Windows-only updater still pulls `zip 4.6.1`, so they are waived with the others
  (2026-12-23). The exposure meanwhile:
  RUSTSEC-2026-0545 is in the WinZip AES reader behind zip's `aes-crypto` feature, and the
  updater declares its `zip 4` with `default-features = false` and enables no features, so
  that reader is not compiled in; RUSTSEC-2026-0548 is in `ZipStreamReader`, and the updater
  reads through `ZipArchive::new(..)?.extract(..)` (`tauri-plugin-updater` 2.10.1,
  `src/updater.rs:903`), never the stream reader.
  The document reader only reads named, size-bounded OOXML parts, never extracts
  entries or applies archive permissions. The updater's ZIP extraction is Windows-only:
  the Unix SUID/SGID and permission-setting paths are not used. Its download path
  verifies the configured minisign signature before installation, so untrusted
  archive bytes cannot reach it through keeper's update flow. The extraction API
  remains reachable for signed Windows releases; compromise of the trusted release
  publisher is a residual risk, not a claim that the dependency is fixed.
  The updater declares its `zip 4` with no compression feature; it used to inflate
  Deflate only because keeper-core's `deflate-flate2` unified onto the same `zip 4`.
  With `createUpdaterArtifacts: true` (not `"v1Compatible"`) Windows updates are bare
  installers rather than ZIPs, so that path does not run today.
  Follow-up: upgrade `tauri-plugin-updater` to a release on `zip >=9` (2.14.1 requires
  `zip ^9` on Windows; with today's tauri 2.12.0 is the newest that resolves, and that is
  still on `zip 4`), then remove all six waivers.
  What zip 9 changes for documents, all of it a named refusal rather than a panic:
  - It looks for the end-of-central-directory record only in an archive's last 64 KiB, so
    a DOCX, PPTX or XLSX with more than 64 KiB of data after that record is now
    unrecognised.
  - It builds a part's decompressor only when the part is read. A part compressed with a
    method keeper does not build (Deflate64, BZIP2, LZMA, Zstandard, …) is therefore
    FOUND by name and refused as "*part* could not be decompressed (…)", where zip 4
    failed the lookup and treated it as absent. For an optional workbook part
    (`xl/_rels/workbook.xml.rels`, `xl/sharedStrings.xml`) that means the whole workbook
    is refused instead of rendering without it; a required part was refused either way.
  - A part that lies low about its uncompressed size is still refused while inflating and
    nothing renders, but zip's own declared-size check now fires before keeper's
    produced-bytes guard, so the reader sees "*part* could not be decompressed (File is
    larger than its declared uncompressed size)" rather than the old "decompression
    bomb" wording. keeper's guard stays: it bounds what is read to the per-part cap plus
    one byte whatever the library does.
- **ZIP / RUSTSEC-2026-0429** (waived 2026-11-11 by the owner until 2026-12-31, and on 2026-12-23
  as said above until **2027-01-31**): `keeper -> tauri-plugin-updater 2.10.1 -> zip ^4`; the fix is only in
  `zip >=9`. The affected `ZipArchive::extract` symlink path is the same exposure as
  above: the document reader never extracts, and the updater extracts on Windows only,
  minisign-verified releases only. Follow-up: the same updater upgrade to `zip >=9`,
  then remove.
- **SQLite / RUSTSEC-2026-0459** (waived 2026-11-11, **waiver removed** in story 115.6):
  the graph now links `rusqlite 0.41.1 -> libsqlite3-sys 0.39.1`, the patched line, and
  keeper-graph-query's exact pin is `=0.39.1`. matrix-sdk-sqlite 0.20.1 asks for rusqlite
  0.41 too (0.21 asks for 0.43; D-39). `libsqlite3-sys` is `links = "sqlite3"`,
  so the whole graph (keeper-core, syncular-client, the graph worker) still
  shares one version (`bun run check:one-sqlite`).

- **curve25519-dalek / RUSTSEC-2026-0620** (waived 2026-12-23): 4.1.3 through
  `openidconnect -> ed25519-dalek 2`. The fault is in the AVX-512 backend, which 4.x builds on nightly Rust alone.
  Matrix's own is on the mended 5.1. Follow-up: an openidconnect on 5.1.

- **zbus / RUSTSEC-2026-0724** (waived 2026-12-27): zbus 5 on Linux alone, in keeper's own crates and under
  `tauri-plugin-opener`, `tauri-plugin-single-instance` and `notify-rust`. A local program can cut keeper off
  from D-Bus until it connects again or is restarted; nothing leaks. Mended in 6.9, while both Tauri plugins
  require zbus 5. Follow-up: zbus 6.9 throughout, once both are on zbus 6.

`bun run check:advisories` holds the lock file against the advisories of the day
(`.github/workflows/advisories.yml`: every day, and when `src-tauri/Cargo.lock` or the
waivers change). It needs the network, so it is no part of a commit's or a push's hooks.
Every waiver has a reason and an end (`EXPIRES`): past that day the check fails until
somebody looked again.

No unmaintained crate is replaced in this lane. Each follow-up upgrades or replaces
the dependency that owns it, rather than substituting an incompatible transitive crate:

| Advisory | Unmaintained crate | Pulled by | Follow-up |
| --- | --- | --- | --- |
| RUSTSEC-2026-0543 | `chrono` | eight of keeper's own crates | Move to `jiff` or `time`, a story of its own. |
| RUSTSEC-2024-0370 | `proc-macro-error` | `glib-macros`, `gtk3-macros`, through Tauri's Linux GTK3 stack | Upgrade Tauri/GTK when their macros replace this dependency. |
| RUSTSEC-2026-0371 | `zbus_names` | `zbus` / `zbus_macros`, through `notify-rust` and `tauri-plugin-opener` | Upgrade those parents to their zbus 6 integration (names moved into zbus). |
| RUSTSEC-2026-0370 | `zvariant` | `zbus` / `zbus_macros` / `zbus_names`, through `notify-rust` and `tauri-plugin-opener` | Upgrade those parents to their zbus 6 integration (wire format moved into zbus). |
| RUSTSEC-2026-0372 | `zvariant_derive` | `zvariant`, through the same zbus 5 parents | Upgrade those parents to their zbus 6 integration (derives moved into zbus). |

## Linux desktop (verified 2026-08-02 on Ubuntu 26.04 + XFCE/ayatana; Lane L, 2026-12-14)

keeper builds and runs on `x86_64-unknown-linux-gnu` and was exercised end to end against a
self-hosted Synapse (login, MSC4186 probe, sync supervisor, tray). Since 2026-12-14 the shell
crate is compiled, linted and tested on Linux by CI (`rust-linux-shell`) and packaged for Nix
(`flake.nix`, `docs/linux.md`). What is different there, and why:

- **Secrets live in the Secret Service when one answers, else in the kernel session
  keyring** (`crates/keeper/src/linux_secrets.rs`). keeper asks the session bus once; with
  gnome-keyring or KWallet present a sign-in survives a reboot. Without one (a container,
  CI, a compositor with no keyring daemon) it uses keyring's `linux-native` keyutils backend,
  whose keys end with the login session. Beside a Secret Service, keyutils is the second
  store: a secret an older build left there, or one the Secret Service would not take (a
  locked keyring whose unlock prompt is dismissed or unanswered for 60 s), is kept there with
  a warning and wins over the Secret Service's copy on read — it is the newer one, since every
  write that reaches the Secret Service clears keyutils — then is moved over. A keyutils that
  cannot be reached at all (`keyctl` blocked by a container's seccomp profile) holds nothing
  that could win, so it never fails a Secret Service write. A delete removes both copies or
  fails. A Secret Service with no default (login) keyring gets one created, behind the same
  60 s prompt — on a write, or on the first read that moves an older keyutils copy over. The
  secret crosses the local session bus unencrypted (`dbus-secret-service` without a crypto
  feature, as libsecret's `plain` session). Two secrets are never kept only in keyutils: the
  at-rest store passphrase (`store_passphrase/<account>`) and the saved recovery key
  (`recovery_key/<account>`) (`platform::desktop::LastingSecret`). A write of one goes to the
  Secret Service, or fails (adding the account, or saving the key, says so); keyutils sees one
  only when an older copy there will not delete and is given the new value, after the Secret
  Service took it. Without a Secret Service they are refused with Rust's sentence, and
  Settings and the key backup dialog do not offer them (`DesktopVm.passphrase_refusal`,
  `recovery_key_refusal`), both decided by the same fact. An unlock prompt left alone is
  given up on after 60 s but not dismissed (`dbus-secret-service` keeps the prompt to
  itself): the dialog stays until it is answered, and a later call on the still-locked
  keyring opens another. Calls on one key wait for each other (a read's move and a write of
  the same key never interleave); calls on different keys never wait behind each other's
  prompt.
- **Shortcuts are Alt-based** (owner ruling, 2026-12-14): ⌘ → Alt, and the ⌥ of a ⌘⌥ chord →
  Ctrl; Super is never bound and AltGr never fires one. Decided once in Rust
  (`keeper_core::platform::desktop`, `PlatformVm.desktop.chord`) and read by `src/lib/chord.ts`.
- **No native menu bar** (`CapabilitiesVm.native_menu_bar` false): the palette and the cheat
  sheet carry every item.
- **Closing the window quits keeper when no tray icon is up**; with the tray it hides as on a
  Mac. A second launch or a `keeper://` link reaches the running keeper
  (`tauri-plugin-single-instance`). The data directory's lock (`keeper.lock`) is taken in
  `setup`, after that plugin; a second keeper it did not end (no usable session bus) runs with
  its local socket off and its agent panels closed, and changes none of the socket's settings.
- **No title bar under a tiling compositor** (Hyprland, sway, niri, river), decided from the
  session's environment (`platform::desktop::Session`).
- **No in-app updater** (`CapabilitiesVm.in_app_updater` false on all of Linux: the Linux
  release carries no updater artifacts); About runs the read-only release check and says how
  that copy updates — through Nix, or by unpacking the new tarball.
- **No "Launch at login" switch in a Nix install**: the autostart plugin would write the
  unwrapped store binary of one generation; the NixOS module's `programs.keeper.autostart`
  starts the wrapper instead.
- **Security copy is per desktop** (`DesktopVm.storage_honesty` and its siblings): disk
  encryption (LUKS) where the Mac names FileVault, the desktop's keyring where it names the
  Keychain.
- **The tray glyph is repainted, not templated.** `icon_as_template` is macOS-only, so the
  authored monochrome-black template would be a black-on-black silhouette on the default
  dark panel. Off macOS `tray::tray_glyph` repaints the same shape in the brand tone with a
  one-pixel contrast halo. State still reads from SHAPE, never colour.
- **A tray menu cannot be replaced once set.** Documented Tauri/ayatana behaviour: the menu
  installed when the tray is created is the menu the user gets, and only its item *content*
  can change afterwards. Recording is macOS-only so its menu never appears here, but any new
  tray affordance must be present in the first-built menu (AD-61).
- **No tray click events.** `TrayIconEvent` and `show_menu_on_left_click` are unsupported on
  Linux; every tray affordance must be a menu item.
- **Global shortcuts are X11-only.** Under Wayland an X11 grab through XWayland registers
  and then never fires, so keeper registers none there and Settings › Shortcuts shows
  `Session::global_shortcuts`' sentence; reassigning one answers the same refusal.
- **No recorder sidecar.** `keeper-rec` is Apple-Silicon macOS only, so `externalBin` is
  emptied by `tauri.linux.conf.json` and `CapabilitiesVm.recording` is false. keeper-cli is
  not a Tauri sidecar here: `scripts/build-linux.sh` packs it beside the app (`bin/keeper-cli`).
- **No transcription engine.** The engine is FluidAudio through a Swift bridge, macOS only
  (Epic 87, D-29), so `CapabilitiesVm.transcription` is false and the transcription surfaces
  are absent; transcripts, the voices bank and the dictionary still sync as files (DW-335).
- **`$XDG_RUNTIME_DIR/tray-icon` must be writable by the app's user.** The tray backend
  writes the icon there; a directory left behind by another user (e.g. a root-run RustDesk
  in the same container) makes the tray fail with `Permission denied` — logged at `warn`,
  non-fatal, no tray.

## Android (Epic 98, story 98.3 — gated by CI, not yet built or run anywhere)

keeper builds for `aarch64-linux-android` from the same project (`gen/android`, AD-414). Its
gate is CI's `Android (compile and debug APK)` job on `ubuntu-latest`, whose first green run
is owed on story 98.3's pull request; until then the Android half has only been type-checked
locally, and Gradle has never built the APK. Neither keeper's Linux dev host nor the Mac has
an Android SDK, and the owner's tablet run (98.3 #7) is owed. What is different there, and
why (`docs/android.md` has the whole list):

- **Secrets live in an encrypted file, not a keychain.** Android's Keystore holds keys, not
  values, so `keeper_core::secret_file` keeps every secret in one XChaCha20-Poly1305 file in
  the app's files directory, keyed by a data key the Keystore wraps (`KeystorePlugin.kt`). A
  tampered file, a lost Keystore key or a newer format is refused and never overwritten;
  starting over is clearing keeper's storage in Android's settings. `keyring` is not in the
  Android build at all (`check:android-graph`): there it would be a mock that forgets.
- **No backups.** The manifest turns backup and device transfer off for everything.
- **Sync is gitoxide in-process**, as on the iPhone: no `git` binary to spawn.
- **No agent, recorder or transcription** — the recorder is honestly `Unsupported`.
- **Voice only in front, from Android 13, and without turn models.** keeper records the
  microphone itself with the device's echo canceller on it and feeds that audio to the
  on-device recogniser in a segmented session (`voice_android.rs`, `VoicePlugin.kt`); no
  recogniser that may use a server is ever made (`voice_on_device`). Android gives an app
  with no microphone foreground service silence behind other apps, so listening stops when
  keeper leaves the front, nothing is read aloud there either, and the switch you left on
  listens again when keeper is back or opened again (DW-412). A device without an echo
  canceller is half duplex: keeper stops listening while it speaks. `ort` has an Android
  library but this build links none, so a turn always ends by the pause (DW-413).
  Not yet run on a device (98.4 #10).
- **Push is UnifiedPush, read only while keeper runs.** keeper registers with a distributor
  (the ntfy app and a server the person runs) only after the person confirmed that one, by
  name and package, in Settings on this device; it gives keeper an endpoint, keeper asks
  that server once per endpoint whether it is a Matrix push gateway and registers an
  `event_id_only` pusher to it only when it answers so (`agents::unifiedpush`), never one of
  its own; a server it cannot reach changes nothing. A push is read in keeper's own
  process with the iPhone's classifier; once Android has stopped keeper — no foreground
  service (AD-414) — a push shows only keeper's generic words. Approve once / Deny need
  Android 12 (an action that requires unlocking); older Android gets no actions. Not yet run
  on a device (98.4 #10).
- **Sign-in is an Auth Tab**, which returns the callback as the activity's result; a
  browser without Auth Tab falls back to a Custom Tab and the claimable `keeper://` deep
  link (PKCE-protected). A verified `https` App Link needs a per-signer `assetlinks.json`
  and homeservers that accept `https` from a native client (DW-1300).
- **keeper's own URLs are spelled `http://<scheme>.localhost/…`**: Android's WebView cannot
  load a custom scheme (`keeper_core::asset_url::UrlForm::HOST`).
- **The tablet** shows the phone's surfaces, the rooms list beside the open room at ≥ 840 dp
  and the proxy dock as a sheet; desktop-only panes stay absent.
- **Sideload only**, signed with the owner's own key (`bun run install:android`); no store
  build (DW-407).
- **The Gradle half of the licence firewall** is two checks: a Linux test over the declared
  coordinates (`android_gradle_dependencies_are_licensed`), and, in the CI job, every group
  Gradle resolves for the APK — transitive dependencies included — against an allow-list
  with each group's licence (`the_resolved_android_classpath_is_licensed`). The allow-list
  covers groups, not single artifacts: a new artifact in a listed group passes unread
  (DW-1290).

## Audited `unsafe` FFI inventory

Policy (2026-07-11): `unsafe_code` stays denied workspace-wide; the `keeper` shell crate and
the desktop-only `keeper-companion-host` crate may carry function-level, audited
`#[allow(unsafe_code)]` exceptions for platform FFI with no safe binding. The graph worker
`keeper-graph-query` carries exactly the eleven below (OD-1), and `keeper-keyed` the twelve
production allowances (K01–K12, plus two test-only in `shim.rs`) that give a database its key
(D-118). `keeper-daemon` carries exactly ten: the eight of `macos_open_probe.rs`, by which
keeper's window and `keeperd` ask a Mac whether a file is open (D-42), and the two of
`linux_open_probe.rs`, by which they ask Linux via `F_SETLEASE` (Story 0.5).
Current inventory:

### Graph worker `keeper-graph-query` (OD-1; story 110.5)

The separate, single-use graph worker executable may carry exactly eleven function-level
allowances, never a crate/module allowance or a first-party unsafe impl. `allocation.rs`
and `native.rs` are the independently reviewed 110.1 sources (accepted head `56196413`)
except for story 115.6's version citations: U01, U02 and U09 were re-read against
`libsqlite3-sys` 0.39.1 (SQLite 3.54.1), whose `sqlite3_mem_methods` binding, header
(`sqlite3_config`, the `SQLITE_CONFIG_*` options used) and `malloc.c` are unchanged from
0.38.2 (3.53.2). `scripts/check-graph-boundary.py` pins their SHA-256, so any edit reopens
the inventory review.

| ID | `keeper-graph-query` function | Boundary |
|---|---|---|
| U01 | `native::register` | Guarded connection handle/statement inspection and pinned static registration |
| U02 | `allocation::install_sqlite` | Pre-initialization SQLite allocator/mmap/journal-spill configuration |
| U03 | `allocation::native_malloc` | Checked charged positive allocation, export `keeper_graph_malloc` |
| U04 | `allocation::native_free` | Owned-header deallocation, also SQLite xFree, export `keeper_graph_free` |
| U05 | `allocation::native_calloc` | Checked multiplication/zeroing, export `keeper_graph_calloc` |
| U06 | `allocation::native_realloc` | Charged replacement/copy/free, export `keeper_graph_realloc` |
| U07 | `allocation::native_strdup` | Valid C-string copy, export `keeper_graph_strdup` |
| U08 | `allocation::native_strndup` | Bounded C-string copy, export `keeper_graph_strndup` |
| U09 | `allocation::sqlite_malloc` | Exact xMalloc ABI adapter |
| U10 | `allocation::sqlite_realloc` | Exact xRealloc ABI adapter |
| U11 | `allocation::sqlite_size` | Exact xSize ABI and owned-header read |

The six exports live inside U03–U08. `sqlite_roundup`, `sqlite_init` and `sqlite_shutdown`
are safe, unexported C-ABI callbacks without allowances. The 110.1 proof's test-only row T12
(`examples/allocation_probe.rs`, behind the removed `proof-executables` feature) does not
ship; its evidence stands against the byte-identical `allocation.rs`. The measurement-only
interposer M1 stays in the 110.1 evidence bundle and is never linked into, shipped with or
loaded by the worker. `keeper-core`, the graph client `keeper-graph`, `keeper-graph-protocol`
and the headless command line `keeper-cli` carry no `unsafe`, and Linux confinement
(Landlock, seccomp, rlimits) and every launch check use
safe bindings (`landlock`, `seccompiler`, `rustix`).

Every callback checks a const-TLS main-thread flag before allocation or pointer access. The
flag is granted only by the crate-private `allocation::enter`, a process-wide one-shot claim
made by the worker's sole entry `engine::start`; a repeated or second-thread claim exits 73.
Allocating callbacks never return NULL, including zero-size requests, and return
16-byte-aligned pointers; exhaustion exits 72 without unwinding. Registration rejects live
statements before entering upstream code, whose `create_function_v2` failure path otherwise
double-frees its cache. The guard enforces the inventory lexically over every first-party
Rust file of the graph crates: every `unsafe` token and export attribute lies inside one of
the eleven functions, no other `unsafe_code` attribute form exists, the three safe callbacks
stay safe and unexported, the redirect header holds no function body, and the worker has no
cargo feature and no example.

**`cap` 0.1.2.** Its `unsafe impl GlobalAlloc` (crate SHA-256
`6f125eb85b84a24c36b02ed1d22c9dd8632f53b3cde6e4d23512f94021030003`) is an audited
dependency row. Concurrent allocation failure can permanently defeat its counter, so the
worker is single-threaded by construction: the const-TLS callback guard, exit 73 on a second
thread's claim, and process-wide seccomp `KillProcess` on `clone`/`clone3`/`fork`/`vfork`.
No `set_limit`. It is not a multithreaded allocator guarantee.

**Accounted-cost conversion (Linux).** glibc's per-chunk overhead on charged allocations is
not charged, so the charge is a conservative conversion of the unchanged 256 MiB
real-allocation budget: **R = 28 MiB**, with `H0 + 4R + 64·N_max + 64 + 8 MiB stack =
261,357,632 B` (H0 = 1 MiB, N_max = 2,101,248 live allocations under 32 bytes). Its premises
are enforced, not assumed:

- **P1′** — the supervisor sets exactly `GQL_STMT_CACHE=0` and
  `GLIBC_TUNABLES=glibc.malloc.mmap_max=0:glibc.malloc.tcache_count=0:glibc.malloc.trim_threshold=536870912:glibc.malloc.arena_max=1`
  (`keeper_graph_protocol::worker::LINUX_WORKER_GLIBC_TUNABLES`; OD-A appends one arena)
  after `env_clear`, and the worker refuses any other environment;
- **P6/B0** — the worker checks its own `VmData` against H0 at the input boundary (after
  confinement, before any input) and exits 74 above it;
- **P6b** — the schema check refuses a repeated object name;
- **P6c** — before every Linux spawn the supervisor refuses (no child) unless its inherited
  soft `RLIMIT_STACK` is finite and at most 8 MiB and `/etc/ld.so.preload` is absent;
- **execution class** (OD-A r6 step 8) — before closing any descriptor the worker requires
  exactly one each of `AT_UID`/`AT_EUID`/`AT_GID`/`AT_EGID`/`AT_SECURE`, `AT_SECURE` 0, equal
  uid/euid and gid/egid and an inherited `no_new_privs`, then `AT_PAGESZ` 4096 and
  `AT_MINSIGSTKSZ` in 1..=12288; otherwise it writes `execution class refused: <label>` or
  `platform prerequisite refused` and exits 74, before B0.

`RLIMIT_AS` 512 MiB stays an independent backstop.

**Supported Linux runtime class (R1, OD-A/Q6).** Exactly one: `agent-image/linux-amd64/trixie/r1`,
defined by keeper-hq's reviewed runtime DSO ledger (`agent/graph-runtime-ledger.json`, schema
`keeper-graph-runtime-ledger/3`) embedded into the spawning binary at build time. A Linux
worker is spawned only when the binary is `linux`/`x86_64`, a ledger is embedded, the
worker's digest is the ledger's, and `keeper_graph::ledger` verifies the tree (every
ledger object resolved in-root through exactly the ledger's symlinks, root-owned with no
group/other write bit, no set-id or sticky bit, no `security.capability`, every parent
root-owned, its SHA-256, each `ld.so.cache` entry reaching the same inode, the absent paths
absent, the ELF facts — DT_NEEDED, PT_INTERP, PT_TLS, writable load pages, BIND_NOW, highest
GLIBC version need, build-id, and no RPATH/RUNPATH/AUDIT) and the process (no mount at or
above a ledger path, a genuine `/proc`, page size 4096, `AT_MINSIGSTKSZ` 1..=12288, Landlock
ABI ≥ 6, seccomp filters). Before every spawn it re-resolves every path and requires the same
identity, then, last, on the spawning thread with nothing awaited between it and the spawn:
`no_new_privs`, equal real/effective/saved/filesystem ids, a non-root euid and no permitted,
effective or ambient capability (ambient read from the thread's `CapAmb`; `capget` does not
return it). Any other tuple — an arm64 image (no worker, OD-B), a host-native keeper-built
worker, a dev host — is `projection_unavailable` before any child exists.

**Abort profile and binding (§10).** The worker artifact is built only with
`--profile graph-worker` (`panic = "abort"`) by `scripts/build-graph-worker.sh`, which
checks that no unwinder entry is imported and writes the digest `keeper-cli` embeds; a worker
rebuilt with plain `--release` has another digest and is refused. There is no search path
and no fallback: `VerifiedWorker::open` takes an absolute path and the expected digest.

**macOS.** The worker runs only under the deprecated, undocumented `/usr/bin/sandbox-exec`
SBPL profile (dyld's libignition needs `/` readable; worker/generation ancestors need
metadata), and only through the explicit `Runtime::macos_evidence` path
(`keeper-cli graph --macos-evidence`). It is evidence only (OD-C): nothing shipped
enables it; macOS has no accounted-cost mechanism of its own and its benchmark is deferred
(DW-KG1-1101-MACBENCH). iOS and Android have no graph worker (`graph::available()` is false;
CI's iOS check excludes the worker and `keeper-cli`; `check:android-graph` rejects them).

GraphQLite is source-built MIT v0.12.0 commit `995a8b9bc25cdd86d4c2b50ff7ff87f0eb236629`
against the sole `libsqlite3-sys`. The builder runs the pinned upstream schema DDL itself
inside its host transaction; both roles verify the complete `sqlite_schema`. The query
authorizer allows exactly the 41 `(table, column)` reads and 9 functions of the reviewed
corpus; a retained statement re-prepares under that exact policy, and a denial fails the
query. Process-wide admission (`keeper_graph::admission`, one per process through
`Admission::process`): 4 query workers per agentd (2 headless), 2 per agent, 1 per context
whatever domain it reads, one builder, at most 16 waiting, 3 s to admit. A projection root
keeps at most two published generations alive (`MAX_RETAINED_GENERATIONS`); a build is
refused while two are referenced. A selected generation a worker refuses as unreadable is
unselected and rebuilt from the accepted history on the next refresh. Query and inspection
deadlines (3 s) and the build deadline (180 s) run from before spawn through exit and reap. A
prefix longer than 100,000 events, more than 1,000,000 live entities or an export over 1 GiB is
an R1 limit: `projection_unavailable: prefix.capacity` (typed `PrefixError::Capacity`, never
`prefix.corrupt`); the verified prefix is kept, so the next refresh resumes rather than replaying.

**Worker value admission (R6).** The builder admits every after-image with the reviewed 110.1
rule, unchanged: nesting at most 16, finite numbers within ±2^53−1, strings at most 65,536
bytes, arrays/objects at most 8,192 entries, keys at most 8,192 bytes, at most 128 KiB of
canonical bytes per image; canonical bytes are serialized from the borrowed value (no
normalized copy). A value the server accepted beyond these (e.g. a title over 64 KiB) makes
the projection `projection_unavailable`: an R1 limit.

### Graph intents, revocation and offline reads (story 112.1)

**Queued changes are local intent, never graph data.** A person's graph change can be
persisted before it is sent (`keeper_graph::queue`, `keeper-cli graph enqueue`) in
`<actor>.graph-queue` beside the replica: one SQLite file per server, domain and actor,
never synced. It holds the whole request identity, the request's canonical bytes and their
digest, and the entry's state. Queries never see it: the default query answers the accepted
graph only, and there is no provisional view. A restored entry is rebuilt from its own
bytes. One whose bytes no longer match its digest is refused and kept as it was; one whose
identity is not the opened one (another server, account, device or domain) is `suspended`
and never sent. A terminal outcome is persisted first, and the payload is deleted after;
terminal records stay until acknowledged or until the server is forgotten. `forget` deletes
the queue files with the server's replicas and logs how many entries in each state it
dropped. Agents keep no offline queue: an agent's `graph_apply` entry is bound to its approval
(`awaiting_approval`), sent only after a person approves and the call's frozen arguments
match the stored request, and after an agent runtime restart an entry never sent is
`refused_locally` while one that may have been sent stays `unresolved` until `graph.outcome`
answers.

**Revocation locks first and cleans up after.** A revocation signal is a refused link, any
revoked graph, receipt or proposal subscription, or the server refusing a read-level call: a
read (`read_status`, `admit_read`, `refresh_context`, a query) or a `graph.outcome` lookup.
A refusal of one request — a command refused at send, or any `forbidden` receipt, whatever
its code — ends that request alone (`rejected forbidden`): no fence, and no other entry is
touched (owner decision 2026-11-12, amending CC-7). Every remote answer is read by one
classifier (`ReplicaError::class`), by the server's stable names: only a refused credential
or scope (`401`/`403`, `sync.auth_required`, `sync.forbidden`, `sync.scope_revoked`) or a
refusal of graph authority (`forbidden`, `context_revoked`, `source_audience`,
`label_unknown`, or an `operation.forbidden` message keeper does not name) is a refusal. The
graph switched off (`graph_unavailable`), an unknown operation, an ended or unbound agent
context (`context_expired`/`closed`/`invalid`, `parent_unavailable`, `context_unbound`), an
invalid request, a failed handler or query, a storage outage and any code keeper does not
name are not: a read answers `sync_pending`, a request retries or ends locally, and nothing
fences. On a signal the domain is fenced: the in-memory gate closes, a `graph_fence` row is
committed in the queue file with the signal's cause, every open entry becomes `disabled`
(identity and payload kept, never sent again), and in-flight workers are killed and the
projection purged. Reads, results, receipts, history and the queue listing refuse from the
first step; a crash at any step restarts locked. The replica's own graph rows are purged only
by the server's scope revocation, which the Syncular client applies atomically. keeper never
deletes them itself. The fence records `purged` only once every subscribed graph table
(111.x's contents and reviews included), the receipts and the proposals read revoked.

**What clears a fence follows from its cause** (owner decision 2026-11-12, H3). The cause is
persisted in the queue file (`graph_fence.cause`, schema version 3), so a restart keeps it
and its clearing rule; a fence written by an earlier build reads as `revocation`, the
stricter. A `credential` fence is one learned from the server refusing this device's
credential: a refused link, or `401`/`403` (`sync.credential_refused`) or
`sync.auth_required` on a read-level call, as when a device stayed offline past its
attestation window. No scope was revoked and no purge will come, so it clears from `revoked`
on fresh authority alone: a working (re-attested) credential, a successful `read_status` (a
person) or an unexpired `admit_read` answered after the fence (an agent), granted
subscriptions and a new projection instance. Every other fence — a revoked subscription or
scope, a refusal of graph authority — is a `revocation` fence: it unlocks only from
`purged`, with the same fresh authority, so one learned before the server's revoke frame
keeps the domain locked. The cause only escalates: a revocation signal while a credential
fence stands makes it a `revocation` fence, `revoked` again and set anew (an admission from
before it is not fresh), and a credential signal never downgrades a revocation fence. After
any regrant a disabled entry stays disabled: it can be discarded or resolved by its own
receipt, never resent.

**The kill switch purges and fences** (owner ruling 2026-11-12, M4). An operator switching
the graph off (`KEEPER_HQ_GRAPH=off`) makes the server resolve the graph scopes to nothing,
so a client sees its graph subscriptions revoked: a `revocation` fence, the projection and
the replica's graph rows purged, and every queued intent `disabled` for good. CC-5's retry on
`graph_unavailable` does not outlive it. Once the graph is switched back on and the
subscriptions are granted again, the purge observed, a normal regrant from fresh authority
restores reads; the intents queued before the switch stay disabled.

**What an answer does to a queued entry** (`keeper_graph::queue::next`, keyed on the
outcome and its typed `PendingCause`, never on text): a receipt resolves it — but a person's
receipt already on the replica settles nothing until the server's current `graph.read_status`
answers, unless the same request's own fresh (not `cached`) acknowledgement is in hand: a
refused status fences the domain and disables the entry instead; with no link or an
unreachable server the cached receipt is not used (a replay refused at send ends that request,
an unanswered one stays as it is); a transport
failure, a transient server error or `graph_unavailable` keeps it and retries the identical
request; `outcome_unresolved` makes it `unresolved` (only a same-id replay or `graph.outcome`,
never a new id); an ended agent context refuses it locally only if it was never sent, otherwise
it stays `unresolved`; a refused `graph.outcome` lookup fences the domain. A resume
(`queue::resume_sends`, `keeper-cli graph resume`'s and the live
harness's one rule) sends only an entry nothing is known of — no receipt, or a lookup the
transport lost — that is queued, or a person's already submitting: never after
`outcome_unresolved` or from `unresolved` (lookup only), never on `graph_unavailable` (its
back-off), never an agent's request that may have been sent. A fenced queue discloses no
frozen request (`GraphQueue::bound` refuses, also after a reopen). The queue file's schema
migration is one transaction with its version bump, and a column an older build already added
is not added again.

**What keeper does not claim.** Revocation stops this device from serving graph data from the
moment it learns of it. It does not erase anything remotely, and it cannot recall bytes
already delivered to a reader. Until the device learns of a revocation, a person may read
what was last authorised (below). The replica purge is the server's: if the server does not
revoke a scope, its rows stay and a `revocation` fence stays `revoked` (locked).

**Last-authorised offline reads (people only).** A person's query or inspect may be served
while the server cannot be reached only when all of these hold:
- the server's `read_status` failed because the request left the device and no status line
  ever came back (`QueryError::Unreachable`). This is decided at the transport while the
  HTTP details are there: once any status line has arrived the server answered, and that is
  never it — a `401`/`403` is its refusal (which fences); any other status, a redirect, a
  body over the limit, or a body that broke off or stalled past the timeout after the status
  line is an unusable answer. Any other failure never serves: a local refusal, a closed
  replica, an unreadable answer, a failed task, a storage error. A refusal fences;
- no fence stands;
- the graph subscriptions are granted and the link is not refused;
- the caller asked for it (`Freshness::AllowStale`, `keeper-cli graph`'s `--allow-stale`);
- the generation was built under the authority the last successful online `read_status`
  answered;
- that answer is not from the future and is at most `OFFLINE_READ_LIMIT` (24 h, inclusive)
  old on the device's clock. A kept answer found to be from the future is distrusted in
  memory and dropped from the queue file on sight. Within a process it never authorises
  again, not even once the clock catches up: only the next successful online `read_status`
  keeps one again. If the drop cannot commit (the file is busy), the row stays distrusted for
  the process and the drop is retried on the next read. **Across a restart this holds only
  if the drop committed.** If it did not, the restarted process trusts the row again once the
  clock is past its `observed_at` and inside the 24 h window. So an offline stale read can lag
  a revocation this device has not yet learned online by up to 24 h plus the clock error.
  What it serves is the same actor's own, already-authorised projection, always `stale`, and
  a persisted revocation fence still refuses. This bound is an explicit accepted exception
  (owner decision 112.1 G3, 2026-11-11), not a durable distrust guarantee.

Everything is checked again at delivery against a fresh clock, and a fence — in memory or
persisted in the queue file by another holder — refuses at every delivery point (each
authority answer and the result), whether or not its cleanup has run. The result is always
`stale`. Offline, nothing builds or extends a projection. The first successful `read_status`
after reconnecting replaces the kept authority. Agents read nothing offline: an agent's
reader refuses whenever its context cannot be refreshed, so offline it is exposed to no
graph domain.

### `keeperd` starts keeper's window (story E02 S3)

**`command-fds` 0.3.4** (Apache-2.0, crate SHA-256
`7f7cac61f94c3dde1a995a8819fa609572d309118648f02d166c21ed1bdfd977`, with its `nix` 0.32.0) is an
audited dependency row of `keeper-daemon`, on Linux and macOS (owner decision 2026-12-19, answer
"b": `preserved_fds` on macOS as on Linux, not `posix_spawn` with `addinherit_np`). Its
`preserved_fds` wraps `pre_exec`: after the `fork` of the multi-threaded `keeperd`, the child runs
one closure that calls only `fcntl` (`F_SETFD` clearing close-on-exec on the shell's end at its own
number) — async-signal-safe, no allocation, no lock — before `exec`, and std then `exec`s the shell
or reports the failed `exec` as the spawn's `Err`. That is the soundness boundary keeper relies on;
a lint-clean wrapper is not the argument.

Fork-safety invariant (within the owner's decision "b", as the coordinator worded it on
2026-12-19):

1. `keeperd` has exactly one spawn path for the shell, `ShellStarter::start`
   (`crates/keeper-daemon/src/start.rs`); it is the only `Command` in `keeperd` and `keeper-daemon`
   carrying `pre_exec`, `fd_mappings` or `preserved_fds`.
2. Between `fork` and `exec` the child runs only async-signal-safe system calls — `command-fds`'
   `pre_exec` (`fcntl`, and for mappings `dup2`/`close`) and nothing else: no allocation, no
   logging, no Objective-C or CoreFoundation call, no other `pre_exec` closure — then `exec`s at
   once.
3. `keeperd` never links AppKit or UIKit (no GUI framework in the daemon).

If a future change needs any work between `fork` and `exec`, `keeperd` switches to `posix_spawn`.
Guarded by `scripts/check-keeperd-frameworks.sh`: `--spawn` (any host, in `bun run check`) fails
when any source of `keeperd` or `keeper-daemon` other than `start.rs` names `pre_exec`,
`before_exec`, `fd_mappings`, `preserved_fds`, `CommandFdExt` or `posix_spawn`, or when `start.rs`
holds anything but its one `preserved_fds` call — a call split over lines, made by path
(`CommandExt::pre_exec(&mut c, …)`) or through a renamed import counts, and its seeded proofs are
`scripts/check-keeperd-frameworks.test.ts`; `--tree` and the macOS `otool -L` check refuse AppKit (below).
Linking Security and Foundation is accepted (below): they are frameworks the parent loads, never
called in the child.

`keeperd` never clears `FD_CLOEXEC` in its own process (a concurrent spawn on another runtime thread
would inherit the end) and never `dup2`s onto a fixed number (it can overwrite std's exec-error
channel, so a failed `exec` would answer `Ok`); after the spawn it reads the parent's copy back
close-on-exec on Linux (`/proc/self/fdinfo`; macOS logs none rather than add `unsafe`). It starts
only the `keeper` beside its own executable — on macOS the bundle's `Contents/MacOS/keeper`,
exec'd directly, never through LaunchServices, `open` or NSWorkspace (a debug build may name another
in `KEEPER_SHELL_BIN`, for tests).

What `keeperd` links on macOS, guarded by `scripts/check-keeperd-frameworks.sh` (`--tree` on any
host in `bun run check`: no `objc2-app-kit`, `cocoa`, `tauri*`, `tao` or `wry` in its macOS tree;
`otool -L` on the built binary in `scripts/check-macos.sh` and CI's macOS job: no AppKit or Cocoa,
no framework outside its pinned allowlist, each entry naming its crate):

- Security, through `security-framework-sys` ← `rustls-platform-verifier` ← `reqwest` ← frozen
  `keeper-core`, and CoreFoundation, through `core-foundation-sys` on the same path and
  `objc2-core-foundation` ← `objc2-foundation` ← `keeper-folder`; Foundation through
  `objc2-foundation` and CoreServices through `fsevent-sys` ← `notify`, both ← `keeper-folder`.
  Refusing them would need a `keeper-core` change (`check:core-frozen`).
- IOKit, through `objc2-io-kit` ← `sysinfo` ← `keeper-daemon` (`src/device_figures.rs`, D-91): what
  this device uses, read once a minute while its person shares it and never before that. It is called in
  the parent alone, as the ones above are. Owed: a run on a Mac (`scripts/check-macos.sh`). On Linux its
  first read raises the process' own limit of open files to the most it may have.
- Since story E05 S1 they are also used before a spawn: `keeperd` builds keeper-core's agents
  server (`DaemonHq`, `crates/keeper-daemon/src/daemon_hq.rs`) at its start, whose HTTP client
  (`reqwest` → `rustls-platform-verifier`) verifies certificates through Security, and on macOS
  its keychain port reads the login keychain (`keyring`'s apple-native backend). So a window may be
  started after Security and CoreFoundation were initialised in the parent. The fork-safety
  invariant above is what keeps that sound: between `fork` and `exec` the child runs only
  command-fds' async-signal-safe `fcntl`, and calls no framework, so a framework's state in the
  parent never runs in the child. The start path now: `main` → `tracing_subscriber` →
  `--data-dir` → `DataLock::acquire` → the tokio runtime and signal handlers → `install_layers`
  (`keeper.db` read-only, the `~/.keeper` layer files) → `DaemonHq::open` (builds the `Hq`; no
  request) → `Headless::start_installed`: `StateStore::open` (SQLite), `keeper_a2ui::compose`
  (SQLite; with a sync target, in the background over keeperd's replica), `Runtime::build`,
  `Server::start_daemon` (a Unix socket), then the `Hq`'s start in the background (replicas,
  discovery over TLS). Owed: this path run on a Mac (`scripts/check-macos.sh hesperia`).

### keeperd's keychain port (story E05 S1, D-2 as its security review amended it)

- `crates/keeper-daemon/src/secrets.rs` reads, stores and deletes the device credential
  (`agents-server/<server>`) under keeper's own service, `dev.tgorka.keeper`. On Linux it goes
  through the window's own rule, `crates/keeper-daemon/src/linux_secrets.rs` (moved there from the
  shell crate so keeperd and the window share one implementation): the Secret Service, with the
  session's keyutils copy beside it winning a read and cleared by a write, so a token one process
  rotated is the one the other reads across a switch of `daemon.mode`. On macOS it goes through
  `keyring`'s apple-native backend (owed: run on a Mac). Under a user service manager keeperd's
  session keyring may not be the login session's; a credential only there reads as none.
- keeperd reads quietly (`linux_secrets::get_quiet`: a locked item is an error, never an unlock
  prompt, and a keyutils copy is not moved) everywhere but its one start check, which may prompt
  once. A store that does not answer gives one warning naming the server and the domains, and is
  asked again quietly, from 5 s doubling to 60 s. The check runs on a thread of its own, so a stop
  returns at once and the runtime never waits on a prompt; the start and the stop are serialised,
  and no start runs after the stop.
- Each write is stamped with a generation: the wall clock in milliseconds, past the process's last and
  past every stamp the write can see in either store (read with no prompt), so a clock stepped back
  or two processes in one millisecond still stamp the later write higher. An old value never
  carries a new stamp: a new Secret Service item is created stamped; an existing entry (in either
  store) is given its value first, then its stamp, so a failure or a cut between leaves the new
  value under its old stamp; a new keyutils entry is stamped first, and its stamp cleared if the
  value cannot be written. A write the Secret Service refused falls back to keyutils stamped past
  the attempt, never at a tie, and a keyutils copy that cannot be stamped beside a stamped Secret
  Service copy fails the write rather than be kept unstamped. Accepted platform limit: the Secret Service
  has no call that sets an existing item's secret and attributes together, so a crash between
  `SetSecret` and `SetAttributes` leaves the new value under its old stamp, where a stamped keyutils
  copy newer than that stamp would still win a read. It never revives an older value, and is strictly
  narrower than before E05 S1, when no copy carried a stamp. keyutils alone (no
  Secret Service) is stamped too. Where it lands:
  an item attribute `keeper_generation` in the Secret Service, a `<key>#keeper_generation` key in
  keyutils. A keyutils copy wins a read only when it is newer than the Secret Service's; an older or
  unstamped one beside a stamped Secret Service copy is stale (it sat in a session keyring the later
  write could not see, such as the login session's while keeperd ran under systemd) and is cleared,
  never moved over the newer copy. Two unstamped copies keep the old rule. An older keeper reads the
  items as before: the stamp is an extra attribute and an extra key. `deploy/linux/keeperd.service`
  sets `KeyringMode=inherit`, so keeperd and the window it starts share the service manager's
  session keyring.
- A debug build alone takes `KEEPER_TEST_SECRETS=<file>` (`#[cfg(debug_assertions)]`, as
  `KEEPER_TEST_DUMPABLE` and `KEEPER_SHELL_BIN`): a JSON object of keys to values read as the
  whole store, so `keeperd`'s process tests hold a paired credential with no desktop keyring; a
  file that does not read is a store that does not answer. A release build has no such seam.

### keeper's window in daemon mode (story E05 S2)

- keeper's window reaches keeperd's agents server through the `window` module over its pair
  (D-1): the Agents window, the agents server's status and domains, a pairing code shown, a
  device revoked, drives (Files, Sync, read-only roots, organise, upload), jobs, the default agent
  and the view mode, the device's name, voice's spoken turns, and Settings' proposal statuses.
  keeperd runs the drives' round and write-back drivers itself, window or none.
- Pairing a code in daemon mode is refused (D-4): `hq_pair_redeem` and `hq_pair_offer_accept`
  answer "Pair this device while keeper's background service is off (Settings › Agents › Local
  socket › Daemon mode), then turn it back on." The pairing's record is keeper-core's own keychain
  item, and its writer writes `keeper.db`, which keeperd never does. Signing the device in with the
  account is not refused: keeperd does it itself (D-102). An adoption or a renewal writes the
  credential's keychain item and `hq/`, never `keeper.db`; the address it signs in to is the one
  already set.
- The account's session (`account/<id>/session`) is written by both processes, the window and
  keeperd, under `<data dir>/account/session.lock` (D-102). Code that refreshes, replaces or
  deletes it (`keeper-oidc`'s refresh, sign-in and sign-out) holds both locks through
  `keeper_core::org_account::session::hold`, and only that hold writes or deletes the item
  (`Held::store`, `Held::delete`). A refresh runs on a task that outlives whoever asked for the token
  (`session::UnderWay`; the app's last event and keeperd's stop wait for it, `session::settle`). Code
  that reads the item in the window goes through `DesktopPlatform`, which in daemon mode holds no copy
  of it and moves none between the Linux stores (`linux_secrets::get_in_place`).
- Owed in daemon mode, each a later rung (D-5): the `keeper-hq-file://` and `keeper-hq-blob://`
  byte protocols (they answer `503`); account moves (`account_move.rs`); drive-backed notes vaults
  and the Notes Assistant's note-to-drive focus (`agent_note_drive`, `agent_session_for_note` and
  a message's focus answer "no drive"); `files_entry_ipc`, `files_phone`, `org_models`,
  `git_retirement`; the macOS Graph view's send driver. Chat, voice capture, recording and
  transcription stay the window's.
- A debug build alone takes `KEEPER_TEST_AGENTS_PROBE=1` (`#[cfg(debug_assertions)]`, as
  `KEEPER_TEST_DUMPABLE`): keeper's window, once attached, runs the daemon-mode relay of
  `agents_choices` and the first `agents_sessions` batch and logs `agents probe: rows=<n>`
  (target `keeper::shell`), so the real-window end-to-end test proves the Agents window answers
  from keeperd. A release build has no such seam.

### The key of every database: `keeper-keyed` (D-118)

SQLite calls a program back only through C, and a database key is given through C. That is all this
crate does with `unsafe`: twelve function-level allowances in two files, none on a crate or a module.
`keeper-vault`, which makes the key, has none. A person's data passes through these functions, so
an edit to one of them is reviewed again. Each carries a `// SAFETY:` comment, and no panic leaves
any callback that SQLite invokes.

| ID | Function | Boundary |
|---|---|---|
| K01 | `shim::install` | Copies SQLite's default file layer (`sqlite3_vfs`), caches native `xOpen`, puts `shim::open` in the copy and registers it |
| K02 | `shim::step_aside` | Makes SQLite's own layer the default again; the copy stays on the list, unused |
| K03 | `shim::open` | `xOpen`: judges under `HELD.read()`, calls cached native `xOpen`, checks header, or refuses before a file is opened |
| K04 | `shim::brings_a_key` | Asks SQLite whether a file's address names a key of its own |
| K05 | `shim::read_header` | Reads the first 16 bytes of an open file through SQLite's own `xRead`, propagating real I/O errors |
| K06 | `shim::watch` | Copies a native `sqlite3_io_methods` table once per VFS and installs thin `xWrite`/`xLock`/`xClose` shims on newly created closed handles |
| K07 | `shim::write` | `xWrite`: delegates to native `xWrite`; invalidates empty-creation provenance on the first successful non-empty write |
| K08 | `shim::lock` | `xLock`: discharges any unclaimed live open reservation (an `ATTACH` bypassing `on_open`) and delegates to native `xLock` |
| K09 | `shim::close` | `xClose`: cleans up the handle watch and any unclaimed live open reservation, then delegates to native `xClose` |
| K10 | `hook::install` | Registers the auto-extension |
| K11 | `hook::on_open` | The auto-extension: the connection's file name in, the key or a refusal out |
| K12 | `hook::give` | `sqlite3_key`, then `PRAGMA cipher_compatibility = 4` |

Two test-only allowances in `shim.rs` read the default layer's name and exercise `read_header` with mock `sqlite3_io_methods`. The hook alone does not do: SQLite has made the
file by the time it runs, so a refusal would leave an empty one behind.

What the design does not cover, and what is done about it:

- **`ATTACH`** calls no hook. A test over the text of keeper's code and of the vendored syncular client
  forbids it (`keeper-keyed/tests/scans.rs`), and with it `VACUUM INTO`, which attaches inside.
- **`?vfs=` in a database's address** goes past the shim, not past the hook: what is locked stays
  refused, but SQLite has made the file by then. The same test forbids it.
- **The reason of a refusal** is an extended code of SQLite's `SQLITE_AUTH`, which
  `keeper_keyed::refusal` reads. A library in between says "authorization denied".
- **Windows:** nothing ships there. The crate has code for its paths that nobody has compiled, and the
  data directory is told there by its spelling alone.
- **The graph's projection** (`<actor>.projection`) stays a plain database below the data directory.
  A separate, confined worker writes and reads it, which has neither the hook nor a key. It holds the
  titles and texts of the graph's nodes. It moves into the closed folder before anybody can switch
  protection on. The worker gets the name of a projection alone, and keeper hands it none that does
  not begin as a plain database (`keeper-graph`'s `projection::header_ok`), so it cannot take a closed
  store for a damaged one.
- **What SQLite sorts and its temporary tables** pass by the key. They stay in memory while the data is
  protected; a file for them is refused whatever a pragma asks for.
- **A copy of a page put back in its place** is accepted, by SQLCipher as by any encryption of a disk.
  Nothing here is proof against somebody who can write to the disk and gives the device back.
- **Never protected** is not without any change: SQLCipher is compiled with `SQLITE_TEMP_STORE=2`, so
  what SQLite sorts stays in memory by default, where the plain build puts it in a file. The files a
  person has are the same to the byte.
- **A `VACUUM` needs as much memory as the database is large**, for everybody and on every system: SQLite
  builds the new one as a temporary database. On 2026-12-26 a 195 MiB database took 226 MiB at its peak
  plain and closed alike (against 18 MiB with a temporary file, as before; closed took 1.0 s against
  0.55 s plain). SQLCipher 4 also keeps 80 bytes per 4,096-byte page for its IV and HMAC, so a closed
  database holds slightly fewer rows per page. A computer bears that. On a phone it is to be decided,
  with the phones' version of protection, whether a large replica may be vacuumed at all; on Android
  the plain build kept such data in memory already.
- **Speed** (one computer, 2026-12-26, medians): a folder of 80 files opens in 0.12 ms instead of 0.09, a
  search and a first start take as long as before. A question that reads every page of a large table
  takes three times as long (20,000 names: 7 ms instead of 2).

### Existing platform exceptions

- keeper's window adopts descriptors inherited from `keeperd` (story E02 S3, KD/AD-7 as amended by
  the E02 S1 spike; extended by Story 2.5 for `KEEPER_SHELL_KEY_FD`, `KEEPER_UNLOCK_CTRL_FD`, and
  `KEEPER_UNLOCK_KEY_FD`): via `libc::fcntl(F_GETFD)`, `BorrowedFd::borrow_raw` and
  `OwnedFd::from_raw_fd` — the single function-level `#[allow(unsafe_code)]` in
  `shell_fd::adopt_var`, `crates/keeper/src/shell_fd.rs`, three `// SAFETY:` comments. A raw
  `F_GETFD` proves the number open (> 2) before any borrow; the borrow only reads (`fstat` matching
  the expected kind — `S_IFSOCK` + `getsockname` `AF_UNIX` + `SO_TYPE` `SOCK_STREAM` for sockets,
  or `S_IFIFO` for the one-shot key pipe — rejecting regular files and mismatched types) and ends
  before ownership is taken; then close-on-exec is set again, `std::env::remove_var` forgets the
  variable, and `shell_fd::harden_process` sets `RLIMIT_CORE = 0` and (on Linux)
  `PR_SET_DUMPABLE 0` (rustix). Precondition: `shell_fd::adopt_mode` is the first statement of
  `main` (`crates/keeper/src/main.rs`), before any thread exists — `remove_var` is not thread-safe —
  and before the process opens a descriptor of its own, so the number names nothing else in the
  process. A debug build's seam, `KEEPER_TEST_DUMPABLE=1` (`#[cfg(debug_assertions)]`, as
  `KEEPER_TEST_LOCK_UNSUPPORTED`), leaves `PR_SET_DUMPABLE` unset (while still keeping
  `RLIMIT_CORE = 0`) so the end-to-end test can read the window's descriptor table; a release build
  has no such seam. Linux and macOS compile and test it; `keeperd` starts a window with one on both.
- keeper's window detects a closed `keeperd` pair behind unread bytes on macOS via
  `rustix::event::kqueue::kevent` (`EVFILT_READ` + `EV_ADD | EV_ONESHOT`, zero timeout, reading
  `EV_EOF` or a non-transient `EV_ERROR`; transient `kqueue`/`kevent` errors return `false`): one
  function-level `#[allow(unsafe_code)]` on `shell_mode::is_closed` (`#[cfg(target_os = "macos")]`),
  `crates/keeper/src/shell_mode.rs`, with a `// SAFETY:` comment. `rustix`'s `kevent` is `unsafe`
  because a `kqueue` can outlive raw descriptors registered on it; here `kq` is a local `OwnedFd`
  dropped before `is_closed` returns while `stream` is borrowed via `AsFd` for the whole call. The
  Linux half uses safe `rustix::event::poll`.
- A notice's press brings keeper's window up under Wayland (agents-in-atlas S5, A4-REQ-01): one
  function-level `#[allow(unsafe_code)]`, `activation::hand_over` in
  `crates/keeper/src/activation.rs`, with a `// SAFETY:` comment, for
  `gdk_wayland_display_set_startup_notification_id`, which the safe `gdk` crate does not bind. It
  runs on GTK's thread, on GDK's own default display and only where that is a Wayland one; GDK
  copies the string. The token is the desktop's, of printable ASCII and at most 512 bytes. Linux
  compiles it; what a compositor does with it is seen on a real desktop alone.
- The companion window's page on macOS (companion E01 S5, CO/AD-8): four function-level
  `#[allow(unsafe_code)]` in `crates/keeper-companion-host/src/companion_process/view_macos.rs`, each with a
  `// SAFETY:` comment, in the process that holds nothing of keeper's. `wry` gives a page's scripts
  no world of their own and answers a view's address by a panic when nothing loaded: `world`
  (`WKContentWorld worldWithName:`), `watch` (a `WKUserScript` in that world, given to the view's
  `WKUserContentController`), `ask` (`evaluateJavaScript:inFrame:inContentWorld:completionHandler:`
  with a block that runs once) and `address` (the view's `URL`). The Linux half,
  `view_linux.rs`, uses safe bindings only.
- The start of HTTPS on Android (Keeperbook, story 4.2): one function-level
  `#[allow(unsafe_code)]` in `crates/keeper/src/tls_android.rs`, with a `// SAFETY:` comment, for
  the `no_mangle` name of the native method `Tls.start` (`gen/android`). Its body is safe:
  `jni`'s `EnvUnowned::with_env` and `rustls_platform_verifier::android::init_with_env`.
- iOS backup exclusion (`NSURL.setResourceValue(NSURLIsExcludedFromBackupKey)`) via
  objc2-foundation, behind `Platform::exclude_from_backup` — the single function-level
  `#[allow(unsafe_code)]` in `IosPlatform::exclude_from_backup`,
  `crates/keeper/src/ipc.rs` — story 14.7 (FR-65).
- macOS PDF export (`WKWebView createPDFWithConfiguration:completionHandler:`) via
  objc2-web-kit, behind `pdf_export::capture`, `crates/keeper/src/pdf_export.rs` — the
  second entry, which called itself that in its own doc comment before this list said so.
- iOS voice port (Epic 62, Stories 62.4 and 62.6, FR-401–FR-403, FR-408, NFR-50/NFR-51):
  `SFSpeechRecognizer` (`authorizationStatus`, `requestAuthorization:`, `initWithLocale:`,
  `supportsOnDeviceRecognition`, `isAvailable`, `supportedLocales` — enumerated once and
  cached, one recogniser per locale, so the person can choose a language that runs on
  the device (Epic 63), `recognitionTaskWithRequest:resultHandler:`),
  `SFSpeechAudioBufferRecognitionRequest` (`setRequiresOnDeviceRecognition:` — always
  `true`, `appendAudioPCMBuffer:`, `endAudio`), `SFSpeechRecognitionTask cancel`,
  `AVAudioSession` (`sharedInstance`, `isInputAvailable`, `recordPermission`,
  `requestRecordPermission:`, `setCategory:mode:options:error:`, `setActive:…`),
  `AVAudioEngine` (`inputNode`, `setVoiceProcessingEnabled:error:`, `installTapOnBus:…`,
  `removeTapOnBus:`, `prepare`, `startAndReturnError:`, `stop`, `isRunning`),
  `AVSpeechSynthesizer` (`speakUtterance:`, `stopSpeakingAtBoundary:`, `isSpeaking`) and
  `NSNotificationCenter` (`addObserverForName:object:queue:usingBlock:` for
  `AVAudioSessionInterruptionNotification`, `AVAudioSessionMediaServicesWereResetNotification`,
  `AVAudioEngineConfigurationChangeNotification` and, since Epic 65,
  `AVAudioSessionRouteChangeNotification`, `removeObserver:`) via objc2-speech,
  objc2-avf-audio and objc2-foundation, behind `keeper_core::voice::VoicePort` and
  `keeper_core::voice::ConsentPort` — twenty-nine function-level `#[allow(unsafe_code)]`
  fns in `crates/keeper/src/voice_ios.rs`, one per concern (`speech_authorization`,
  `microphone`, `microphone_consent`, `ask_speech`, `ask_microphone`,
  `on_device_locales`, `recognizer_for`, `configure_session`, `set_session_options`,
  `release_session`, `start_capture`, `stop_capture`, `engine_running`, `start_request`,
  `end_request`, `finish_request`, `read_result`, `observe_session`, `route_change_reason`,
  `interruption_notice`, `forget_observer`, `new_synthesizer`, `voice_languages`,
  `voice_for_language`, `voice_name`, `detect_language`, `speak_text`, `stop_speech`,
  `is_speaking`), each
  with a `// SAFETY:` comment citing the Apple contract it relies on. `start_capture`
  also carries `#[allow(clippy::arc_with_non_send_sync)]`: the request slot the audio tap
  reads is shared with the audio thread inside a block, which Rust cannot see — the
  SAFETY comment is the argument. No server recognition path exists in the file, and the
  port never prompts on its own: the two permission dialogs are reached only through
  `ConsentPort`, whose timing is decided in `keeper_core::voice::authorization`.
- The background made explicit, iOS port (Epic 65, Story 65.4, FR-450–FR-452, NFR-55,
  AD-193): one new audited fn, `route_change_reason` (`crates/keeper/src/voice_ios.rs:1705-1731`)
  — reads `AVAudioSessionRouteChangeReasonKey` from a route-change notification's `userInfo`
  into the framework's own name for the reason (headphones, a car kit, the speaker), for the
  phone's record; and `observe_session` (`:1635-1699`) grows a third observer, on
  `AVAudioSessionRouteChangeNotification` (`:1681`), counted in the twenty-eight above. No
  new class is reached. What changed in behaviour rather than in FFI (module doc `:51-82`;
  `Worker::resume` `:882-909`, `Worker::give_up` `:914-918`, `Worker::on_audio` `:933-1022`):
  a resume after an interruption is bounded — `RESUME_FAILURES_TOLERATED` (`:230`), twelve tries at the
  existing 5 s `RESUME_RETRY`, a minute — after which the port records `refused` in the ring
  and tells the turn, so a session the system will not give back (an accepted call, a
  suspension) reads as a refusal with its remedy (open keeper; D-13 re-arms on
  `lifecycle::came_back`) rather than as silence. The limits sentence the port shows is
  rewritten from Apple's documented interruptions (`keeper-core/src/voice/platform.rs:82`;
  `docs/ios.md`, *Limitations*). **Not yet run on hardware where it matters**: the
  background run on kalypso — armed, another app in front, three minutes, the phrase heard;
  a call accepted and ended — is the story's acceptance and is owed in DW-228 (its iOS
  half); until it is recorded, the sentence is what Apple documents, not what was observed.
- The Live Activity bridge, iOS only (Epic 65, Story 65.5, FR-453–FR-455, NFR-56, AD-194):
  the first FFI in the shell crate that is **not** objc2 — ActivityKit has no Objective-C
  surface, so `crates/keeper/src/voice_island.rs` (`#[cfg(target_os = "ios")]`) declares one
  `extern "C"` block (`:182-187`: `keeper_island_start`, `keeper_island_update`,
  `keeper_island_end`, `keeper_island_free`) against `@_cdecl` functions compiled into the
  app target from `gen/apple/Sources/keeper/KeeperIsland.swift`, and three function-level
  `#[allow(unsafe_code)]` fns, one per call — `bridge_start` (`:197-218`), `bridge_update`
  (`:221-228`), `bridge_end` (`:231-238`) — each with a `// SAFETY:` comment: NUL-terminated
  buffers that outlive the call, copied on the Swift side; the one string that crosses back
  (the refusal sentence from `start`) is `strdup`'d by Swift and released by
  `keeper_island_free`, the ownership stated in the Swift file's header. `libapp.a` is a
  static archive the Xcode project links, so the four symbols resolve against the app's own
  Swift objects at link time; the `extern` block compiles on the Linux host and only the
  Mac link proves it exists. What is decided — the state word per turn state, when to renew
  before Apple's eight-hour end (`RENEW_AFTER`, 7 h 45 m,
  `keeper-core/src/voice/island.rs:43`), how long a failure card lingers (`FAILURE_LINGER`,
  30 s, `:38`) — is `keeper_core::voice::island`, pure and tested on the dev host, with no
  platform `cfg` and no `tauri`; the bridge only carries it. Every call is local
  (`pushType: nil`; the app's APNs entitlement and App Group are push's, never the island's —
  `docs/egress.md`, *The phone's record and the island add no egress*), and a request the system refuses (in the background, on a free
  team) is recorded once in the ring as `island:refused` and retried when keeper is active again
  rather than looped. **Not yet compiled anywhere**: the Swift, the extension target and
  the link are proven only by the Mac gate and the kalypso install (DW-222).
- The island's colours are Swift literals the design gate cannot see (Epic 65, Story 65.5):
  `gen/apple/KeeperIsland/KeeperIslandLiveActivity.swift` carries the dark set's hexes —
  ground, text, text-dim, accent, ok, danger — as SwiftUI `Color` literals with the token
  names in comments, because there is no Swift token file and `check:design` scans no Swift.
  A retune of `DESIGN.md`'s dark set does not reach the card until someone edits those
  literals by hand; the comment names the token so the edit is a lookup, not a guess.
- macOS voice port (Epic 63, Story 63.4, FR-417–FR-419, FR-408, NFR-53, AD-175):
  `SFSpeechRecognizer` (`authorizationStatus`, `requestAuthorization:`, `initWithLocale:`,
  `supportsOnDeviceRecognition`, `isAvailable`, `supportedLocales` — enumerated once and
  cached (0.41 s for 63 locales on hesperia), refreshed when the person changes
  `voice.locale`, so the recogniser is built for a locale that runs on this Mac
  rather than for the system locale (Epic 63; `localeWithLocaleIdentifier:` and
  `currentLocale` are safe bindings), `recognitionTaskWithRequest:resultHandler:`),
  `SFSpeechAudioBufferRecognitionRequest` (`setRequiresOnDeviceRecognition:` — always
  `true`, `appendAudioPCMBuffer:`, `endAudio`), `SFSpeechRecognitionTask cancel`,
  `AVAudioApplication` (`sharedInstance`, `recordPermission`,
  `requestRecordPermissionWithCompletionHandler:` — macOS 14+; on 11–13 the class is
  absent and the port reports the microphone grant as denied, at error level, rather than
  guess), `AVAudioEngine` (`inputNode`, `inputFormatForBus:` for the no-input-device check,
  `outputFormatForBus:`, `installTapOnBus:…`, `removeTapOnBus:`, `prepare`,
  `startAndReturnError:`, `stop`, `isRunning`), `AVSpeechSynthesizer` (`speakUtterance:`,
  `stopSpeakingAtBoundary:`, `isSpeaking`), `NSNotificationCenter`
  (`addObserverForName:object:queue:usingBlock:` for
  `AVAudioEngineConfigurationChangeNotification`, `removeObserver:`) and `NSProcessInfo`
  (`endActivity:` for the App Nap assertion; `beginActivityWithOptions:reason:` is a safe
  binding) via objc2-speech, objc2-avf-audio and objc2-foundation, plus CoreAudio's
  `AudioObjectGetPropertyData` (declared in the file; the default input device, then its
  `kAudioObjectPropertyName` as a +1 `CFStringRef` the fn takes ownership of and releases
  once), behind `keeper_core::voice::VoicePort` and `keeper_core::voice::ConsentPort` —
  twenty-four function-level `#[allow(unsafe_code)]` fns in
  `crates/keeper/src/voice_macos.rs`, one per concern (`speech_authorization`,
  `microphone_consent`, `ask_speech`, `ask_microphone`, `input_present`,
  `on_device_locales`, `recognizer_for`, `start_capture`, `default_input_device_name` —
  read only after voice processing was refused, for the half-duplex sentence (AD-213) —
  `stop_capture`, `engine_running`, `start_request`, `end_request`, `finish_request`,
  `read_result`, `forget_observer`, `new_synthesizer`, `voice_languages`,
  `voice_for_language`, `voice_name`, `detect_language`, `speak_text`, `stop_speech`,
  `is_speaking`), each with a `// SAFETY:` comment citing the Apple contract it relies on.
  `start_capture` also carries
  `#[allow(clippy::arc_with_non_send_sync)]` for the same request slot as the iOS port. No
  `AVAudioSession` call exists in the file — the class does not exist on macOS — so there
  is no category, no ducking and no interruption observer; half-duplex is
  `keeper_core::voice::may_record`'s, and the port never records while it speaks. No
  server recognition path exists in the file, and the port never prompts on its own.
  **Not yet compiled where it was written**: the file was authored on a Linux host and
  gated by `keeper-core`'s platform-neutral voice tests and the on-device source scan;
  its first `cargo clippy --target aarch64-apple-darwin` and first run are on the Mac.
- Voice selection and on-device language detection, both ports (Epic 64, Story 64.2,
  FR-429–FR-432, AD-182, AD-183, AD-188): `AVSpeechSynthesisVoice` (`speechVoices` —
  enumerated once and cached beside the locales, refreshed when the person changes
  `voice.locale`; 180 voices on hesperia, one Polish — `language`, `name`, and
  `voiceWithLanguage:`, whose `nil` is refused as `VoiceUnavailable::NoVoice` naming the
  language and the platform's voice-download page, never a fall-through to the default
  voice), `AVSpeechUtterance setVoice:` (set on every utterance; no utterance is spoken
  without an explicit voice), and `NLLanguageRecognizer` (`new`, `setLanguageConstraints:`
  — the languages this device has voices for plus the listening one, so the answer is
  classified only among languages it could be spoken in — `processString:`,
  `dominantLanguage`) via objc2-avf-audio and objc2-natural-language 0.3.2 (`Zlib OR
  Apache-2.0 OR MIT`, features `NLLanguage` + `NLLanguageRecognizer`, objc2 ≥ 0.6.2,
  objc2-foundation ^0.3.2), behind `keeper_core::voice::VoicePort::{voices, listening,
  detect_language, speak}` — the four fns `voice_languages`, `voice_for_language`,
  `voice_name`, `detect_language` and the changed `speak_text` in each of
  `voice_macos.rs` and `voice_ios.rs`, counted in the totals above, each with a
  `// SAFETY:` comment. `NaturalLanguage` is a system framework with no network path:
  no answer text leaves the device to be classified, and `docs/egress.md` gains no
  destination. Which voice is used is `keeper_core::voice::speech::choose_voice`'s
  decision over (detected, listening, voices) — a pure function with a truth table —
  and the ports only enumerate, detect and obey (AD-183).
- The input level, both ports (Epic 64, Story 64.3, FR-433–FR-435, AD-186): `AVAudioPCMBuffer`
  (`floatChannelData` — `nil` when the buffer is not 32-bit float, checked rather than
  assumed, `frameLength`, `stride`) read inside the existing tap block of `start_capture`,
  plus one `std::slice::from_raw_parts` over `frameLength × stride` samples that lives only
  for the duration of the tap call and is never stored, via objc2-avf-audio — no new
  `#[allow(unsafe_code)]` fn: the calls sit in the `start_capture` already counted in each
  port's total (`crates/keeper/src/voice_macos.rs:1273-1282`; `voice_ios.rs:1355-1364`), and
  the SAFETY comment on that fn carries the buffer contract (`voice_macos.rs:1248-1256`;
  `voice_ios.rs:1328-1336`). The recogniser receives every buffer, unchanged, before the meter
  reads it; the RMS goes to `keeper_core::voice::level::Meter`, which decides the scale
  (−60 dBFS floor), the smoothing (40 ms attack, 250 ms release) and the rate (at most one
  reading every 40 ms, only on change), so the audio thread sends at most ~25 messages a
  second and never one per buffer. Only a number in `0.0..=1.0` leaves the tap; no sample
  does. There is no second tap: `installTapOnBus:` allows one per bus, and the level shares
  the recogniser's.
- End of turn by meaning, both ports (Epic 97, Story 97.2, AD-411): `AVAudioFormat
  sampleRate` read once in `start_capture` (already counted), and one new audited fn per
  port, `finish_request` — `SFSpeechAudioBufferRecognitionRequest endAudio` alone, after the
  worker took the request out of the tap's slot, so the task delivers its final words
  instead of being cancelled (`keeper_core::voice::VoicePort::finish_recognition`, counted
  in the totals above); the port then tells the turn when `endAudio` ran. The tap also
  copies channel 0 into a buffer from a fixed pool held by
  `keeper_core::voice::end_of_turn::Ear` for one listener thread, which runs the turn
  models (`voice_turn_models.rs`, ONNX Runtime) while the turn is `Listening`; the samples
  go nowhere else. The tap never allocates and never waits: it only tries the lock on the
  pool's line, and with the lock held (a listener being attached or detached) or no free
  buffer, the audio is dropped, counted (`Ear::dropped`) and the listener starts afresh.
- Speaking over an answer, both ports (Epic 97, Story 97.3, AD-411): four function-level
  `#[allow(unsafe_code)]` items in `crates/keeper/src/voice_synthesizer.rs`, which both
  Apple ports share and which the ports' totals above do not count — the `class` module
  around `define_class!` for `SpeechDelegate` (an `NSObject` subclass implementing
  `AVSpeechSynthesizerDelegate`'s `speechSynthesizer:didFinishSpeechUtterance:` alone; its
  one ivar is the port's event sink; the `web_auth_apple.rs` precedent), `set_delegate`
  (`setDelegate:`, a weak property — the worker keeps the delegate as long as the
  synthesiser), `pause_speech` (`pauseSpeakingAtBoundary:AVSpeechBoundaryImmediate`) and
  `continue_speech` (`continueSpeaking`), each with its `// SAFETY:` comment, behind
  `keeper_core::voice::VoicePort::{pause_speaking, continue_speaking}`. The delegate only
  reports that an utterance was read to its end (`TurnEvent::SentenceSpoken`); whether to
  pause, resume or stop, and how far the person heard, is `keeper_core::voice` and
  `keeper_core::agents::spoken::HeardMark`'s. While the turn is `Speaking` or `Paused` the
  same `Ear` listener hears the person over the answer on a capture with voice processing
  (`half_duplex()` is `None`), and on no other; the samples still go nowhere else.
- The account sign-in sheet, iOS (Epic 82, AD-311; macOS dropped it for the default browser):
  `ASWebAuthenticationSession` (`initWithURL:callback:completionHandler:` with
  `ASWebAuthenticationSessionCallback callbackWithCustomScheme:` behind
  `available!(macos = 14.4, ios = 17.4)`, else the deprecated-but-shipping
  `initWithURL:callbackURLScheme:completionHandler:`; `setPresentationContextProvider:`,
  `setPrefersEphemeralWebBrowserSession:` — always `false`, so the sheet shares Safari's
  cookies and offers passkeys — `start`, `cancel`), the framework's
  `ASWebAuthenticationSessionErrorDomain` extern static, and one Objective-C class of
  keeper's own, `Anchor` (`define_class!`, `NSObject` subclass, main-thread-only,
  implementing `ASWebAuthenticationPresentationContextProviding` by returning the main
  window) via objc2-authentication-services 0.3.2 (`Zlib OR Apache-2.0 OR MIT`, features
  `std`, `block2`, `ASFoundation`, `ASWebAuthenticationSession`,
  `ASWebAuthenticationSessionCallback` — the epic's one new crate), behind
  `keeper_core::platform::Platform::start_web_auth` — `crates/keeper/src/web_auth_apple.rs`:
  the `anchor` module (`#[allow(unsafe_code)]` on the module, because `define_class!` is
  `unsafe impl`s by construction), `window_of` (`UIWindow` through `PlatformWebview::view_controller`), `anchor_state` (three `msg_send!` reads — `windowScene`, `activationState`, `isKeyWindow` — so a window that is not the active one is waited for rather than refused by Apple; when to present and when to give up is `keeper_core::sign_in_sheet`'s, and `activation`/`previous_sheet` beside it hold no `unsafe`), `present`, `is_session_error` and `dismiss` (`cancel` on sheets keeper has already retired; `retire_ended` reaches it and holds no `unsafe`) —
  each function-level `#[allow(unsafe_code)]` with a `// SAFETY:` comment on every block.
  Which sheets are open is `keeper_core::sign_in_sheet::Sheets`, a main-thread table
  keyed by a per-sheet id: a sheet retires explicitly on its completion, keeper's own
  cancel, a refused `start` and its sign-in ending however it ends — the registry's end
  hook (`OAuthFlowRegistry::on_end`) queues `retire_ended` on the main dispatch queue the
  moment a flow stops waiting, its deadline and a superseding sign-in included (R608-02) —
  never by waiting for a completion after keeper's `cancel()`, which Apple does not promise
  (R608-01); a completion that finds its sheet retired does nothing. Each sheet also holds
  its original registry registration's `FlowId`: delayed cleanup retires that sheet even
  if its OAuth state was reused, and never cancels the replacement. The session, the
  anchor (a weak property on the session) and the completion block are held together and
  released on the main thread in AppAuth's `OIDRetainSessionBriefly` order (R608-03):
  `dispatch_async` to the main queue, and from that turn `dispatch_after` `RETENTION` (2 s)
  on the main queue (dispatch2 0.3, safe bindings, already in the tree through tao), so the
  retention starts once the main thread is free and never runs inside the completion.
  Release is per sheet; an older timer cannot release a newer retired sheet. The
  completion hands the callback URL to `OAuthFlowRegistry::resolve` and a cancel to
  `OAuthFlowRegistry::cancel` for that one state. A system failure goes through
  `not_shown`: linked sign-ins keep waiting for the manual callback; other flows fail
  (`crates/keeper/src/web_auth.rs`, tested on Linux).
  On iOS the class is reached only by name, so `gen/apple/project.yml` links
  `AuthenticationServices.framework` explicitly (Speech's reason). macOS, Linux and Windows keep the port's default — the default
  browser and the `keeper://` deep link. On a Mac the sheet was a separate Safari window
  whatever the person's browser was, which kept them away from the browser and password
  manager they actually sign in with. **Not yet
  compiled anywhere**: written on the Linux host, where the shell crate does not build;
  the macOS and iOS CI jobs are its first compile and hesperia/kalypso its first run.
- On-device transcription, macOS only (Epic 87, D-29, AD-339, DW-339): **no new entry in the
  shell crate.** The FFI lives in the vendored dependency `tools/fluidaudio-rs/` (a fork of
  `fluidaudio-rs`, MIT, `LICENSE` kept and `NOTICE` naming FluidInference, over FluidAudio
  0.17.4): its `src/ffi.rs` declares the `extern "C"` block against `@_cdecl` functions in
  `swift/FluidAudioBridge.swift`, and its `src/lib.rs` wraps them in a safe API. The crate
  sits outside `src-tauri/`, so it is never a workspace member and the workspace's
  `unsafe_code = deny` does not reach it; it is a path dependency only in the keeper crate's
  `[target.'cfg(target_os = "macos")'.dependencies]`. `crates/keeper/src/transcribe_macos.rs`
  calls that safe API and carries no `#[allow(unsafe_code)]`. The bridge loads models only
  from a directory it is given and names none of FluidAudio's download helpers, enforced with
  keeper's own transcription sources by `keeper-core/tests/transcription_on_device.rs`
  (NFR-105). Consequences on the Mac: the bundle's `minimumSystemVersion` rises from 11.0 to
  14.0, FluidAudio's platform floor, below which its statically linked Swift library would
  stop keeper from launching; transcription itself is offered only on Apple Silicon with
  macOS 15 or later, because FluidAudio's community-1 diarizer crashes on 14 (upstream #878,
  AD-349). The static library imports `@rpath/libswift_Concurrency.dylib`, and a
  dependency's link arguments do not reach the app's link, so `crates/keeper/build.rs` adds
  the rpath `/usr/lib/swift` on macOS. Building it needs Xcode 26 / Swift 6.2
  (`swift-tools-version: 6.2`), and SwiftPM fetches FluidAudio from github.com at build
  time. Linux, Windows and iOS have no engine: the dependency is target-gated, and
  `transcribe_ipc`'s `AbsentEngine` answers `Unsupported` there (DW-335).
- `keeper-transcribe` (D-117), a program of its own for a server and in neither app: ONNX Runtime 1.28.0 through the same
  pinned `ort`, with pyke's `ms@1.28.0/x86_64-unknown-linux-gnu`, whose hash is in `NOTICE`; and `symphonia` 0.5.5 (MPL-2.0)
  for the containers and codecs it reads. An image that carries it carries `NOTICE` and `licenses/onnxruntime-1.28.0/` too. Its
  models are no part of keeper: Parakeet and the WeSpeaker voice model are CC-BY-4.0, the segmentation model MIT, and
  their licence files lie beside them.
- The turn models, Apple silicon macOS and the iPhone (Epic 97, D-36, AD-410): **no new entry in the
  shell crate.** ONNX Runtime 1.28.0 is reached through `ort` 2.0.0-rc.13 (MIT OR Apache-2.0,
  exact pin, default features off, no execution provider), whose own `unsafe` stays in that
  crate; `crates/keeper/src/voice_turn_models.rs` uses its safe API and carries no
  `#[allow(unsafe_code)]`. The runtime itself is not a cargo package: `ort-sys`'s build
  script downloads one static `libonnxruntime.a` per target from pyke (`cdn.pyke.io`,
  `ms@1.28.0/aarch64-apple-darwin+coreml` and `ms@1.28.0/aarch64-apple-ios+coreml`, each
  checked against the sha256 `ort-sys` pins) **at build time** on CI and hesperia — the app
  never contacts that host. It is Microsoft's ONNX Runtime, **MIT** (microsoft/onnxruntime tag
  `v1.28.0`, commit `da9b5e36`, licence read 2026-10-05); the archive carries no licence file,
  so the licence and the artefacts' hashes are recorded in the repository's `NOTICE`, and its
  LICENSE and `ThirdPartyNotices.txt` at that tag (what it bundles: Eigen, MPL-2.0, among them)
  are copied into `licenses/onnxruntime-1.28.0/`. Both apps carry `NOTICE` and `licenses/`
  (`keeper.app/Contents/Resources/` through `tauri.conf.json`, the top of the iPhone app through
  `gen/apple/project.yml`); `scripts/bundle-notices.test.ts` pins the two configurations and the
  install paths' bundle guard refuses a built app without them. `cargo deny` sees `ort`, `ort-sys` and their build-time crates, not this
  library. The library is linked statically into keeper on both platforms; its minimum OS
  (macOS 13.4, iOS 15.1) is below keeper's (14.0, 16.2). The iOS app links `libapp.a`
  through Xcode, so `gen/apple/project.yml` names `CoreML.framework` and `libc++.tbd`, which
  the library needs; only `bun run install:ios` proves that link. No Intel macOS library is
  published, and only the device's iOS library is recorded, so `ort` is a dependency of Apple
  silicon macOS and the arm64 iPhone alone (`target_env` not `sim`): an Intel Mac and the iOS
  simulator build without it, have no turn models and keep voice's pause rule. The models
  load only by path from `<data_dir>/models/` after the turn group's completion marker; the
  runtime's model download (`fetch-models`) is not compiled in, and its call is a forbidden
  token in `keeper-core/tests/voice_on_device.rs`.
- The notification extension's C ABI, iOS (Epic 98, story 98.1, R24(14); the one
  exception outside the shell crate, ruling of rung `agents-98-nse`): the extension's
  Swift (`gen/apple/KeeperNotify/NotificationService.swift`) calls Rust, so
  `crates/keeper-nse/src/lib.rs` exports two `#[no_mangle] pub unsafe extern "C"` fns,
  each function-level `#[allow(unsafe_code)]` with a `// SAFETY:` comment —
  `keeper_nse_handle` (reads the NUL-terminated request with `CStr::from_ptr`; the
  buffer is Swift's `withCString` and lives for the call) and `keeper_nse_free`
  (`CString::from_raw` of the answer `keeper_nse_handle` returned, released once by
  Swift). Both stop a panic with `catch_unwind` before it reaches the C ABI (a panic
  is the generic notification). Everything between is safe Rust taking and returning
  JSON (`keeper_nse::handle_json`), tested on Linux; `keeper-core` stays without `unsafe`.
- Push's C ABI in the app, iOS (Epic 98, story 98.1, AD-412): the app's notification
  delegate (`gen/apple/Sources/keeper/KeeperPush.swift`, declared to Swift by
  `Sources/keeper/keeper_push.h`) calls Rust, so `crates/keeper/src/push_ios.rs` exports
  three `#[no_mangle] pub unsafe extern "C"` fns, each function-level
  `#[allow(unsafe_code)]` with a `// SAFETY:` comment — `keeper_push_action` (an action's
  request, read with `CStr::from_ptr` from Swift's `withCString` buffer; returns null or a
  `CString::into_raw` answer), `keeper_push_open` (a tap's `userInfo`, read the same way)
  and `keeper_push_free` (`CString::from_raw` of an answer, released once by Swift) — plus
  `received`, the one `CStr::from_ptr` both readers share, and `bridge_install`, the call
  into Swift's `keeper_push_install` with a buffer that outlives it. What an action sends and
  where a tap lands are `keeper_core::agents::push` (`action_decision`, `tap_target`), safe
  and tested on Linux. The APNs token reaches Rust through keeper's patched tao
  (`tools/tao/NOTICE`, change 3), whose new app-delegate methods read `NSData` bytes and an
  `NSError`'s description with `msg_send!` in tao's own style.
- The Mac's own session, for listening that ends with the lock (D-128): `crates/keeper/src/mac_session.rs`, one audited function,
  `is_the_persons`. The call, `CGSessionCopyCurrentDictionary`, has a safe binding; what is audited is that its `CFDictionary` is
  read as the `NSDictionary` it is bridged to, with string keys and values that are asked for their class before use. The key for
  the lock, `CGSSessionScreenIsLocked`, stands in no header of Apple's; it was seen true on a locked Mac with macOS 27.0
  (28 Dec 2026). Should a later macOS drop it, a locked Mac would listen as before D-128: look again with each new macOS
  (`ioreg -n Root -d1 -a` shows the same dictionary).
- macOS open-file probe for drive release (story 119.1, decision 2 (R2), updating the crate location and proof rule of D-42 in `docs/decisions.md` since 2026-12-28): `crates/keeper-daemon/src/macos_open_probe.rs` (moved from `crates/keeper/src/macos_open_probe.rs`) inspects open vnode descriptors via Darwin `libproc` behind `keeper_files::local::Probes` (`open` and `open_pass`; `keeper_daemon::ports::probes`, for keeper's window and `keeperd` alike), keeping `keeper-folder` and `keeper-files` 100% `unsafe`-free. Eight narrow function-level `#[allow(unsafe_code)]` helpers wrap each C call with a `// SAFETY:` comment — `clear_errno` and `last_errno` (read/write thread-local `errno` through `libc::__error()`), `current_euid` (`libc::geteuid()`), `proc_list_all_pids` (`libc::proc_listpids` with NULL/0 size probe or bounded `Vec<pid_t>` buffer), `proc_short_bsd_uid` (`libc::proc_pidinfo` `PROC_PIDT_SHORTBSDINFO` into a 64-byte `#[repr(C)] ProcBsdShortInfo` with compile-time size/offset assertions and runtime `got == 64` check), `proc_list_fds_size` and `proc_list_fds_fill` (`libc::proc_pidinfo` `PROC_PIDLISTFDS` with NULL/0 size probe or bounded `Vec<proc_fdinfo>`), and `proc_fd_vnode_info` (`libc::proc_pidfdinfo` `PROC_PIDFDVNODEINFO` into a `#[repr(C)] VnodeFdInfo` with compile-time size assertions). A file is said to be closed only after this process can open `path` itself without following a symlink and `PROC_PIDFDVNODEINFO` on `own_pid` reports the matching `(dev, ino)` (`is_told_of`); cross-process `PROC_PIDFDVNODEINFO` `EPERM` on another process remains a D-42 blind spot that `is_told_of` does not detect (requiring real-Mac `launchd` verification `119.1-D3`). Policy and device-ID comparison (`keeper_files::local::{dev_u32, dev_ino_matches_u32}`) stay safe Rust tested on Linux; `keeper-cli` by itself has no such probe on a Mac, so there it answers `Unknown` and a file stays; real-process macOS tests run under `#[cfg(all(test, target_os = "macos"))]` in macOS CI. The helpers lie in `keeper-daemon` and no longer in the `keeper` shell crate because `keeperd` does not link that one and would otherwise answer "cannot tell" for ever (the coordinator, 2026-12-28); the crate stays under `unsafe_code = "deny"`, and its test `only_audited_open_probe_helpers_may_be_unsafe` is red at an eleventh or in any other file. They can go once a safe binding under a permissive licence offers `proc_listpids`, `proc_pidinfo` and `proc_pidfdinfo`, or macOS says of one file whether anybody else has it open, as Linux does with a lease.
- Linux open-file probe for remote deletes and drive release (Story 0.5, `E00-REQ-11`): `crates/keeper-daemon/src/linux_open_probe.rs` asks the kernel via a transient write lease (`fcntl(fd, F_SETLEASE, F_WRLCK)` + immediate RAII `F_UNLCK`) behind `keeper_files::local::Probes` (`open` and `open_pass`; `keeper_daemon::ports::probes`, shared by keeper's window and `keeperd`), keeping `keeper-folder`, `keeper-files`, `keeper-core`, `keeper-cli`, and downstream `keeper-agentd` 100% `unsafe`-free and `libc`-free. Exactly two narrow function-level `#[allow(unsafe_code)]` helpers wrap the C calls with `// SAFETY:` comments — `ignore_sigio` (installs `SIGIO -> SIG_IGN` with `SA_RESTART` once via `OnceLock` using `libc::sigemptyset` and `libc::sigaction` after auditing `src-tauri/` and linked crates for zero `SIGIO`/`F_SETOWN`/`O_ASYNC` usage; if setup fails, `F_SETLEASE` is disabled so `SIGIO` can never terminate the process) and `probe_write_lease_fd` (takes a `BorrowedFd<'_>` of a regular file pre-checked via `symlink_metadata` before `open(2)` and calls `libc::fcntl(fd, F_SETLEASE, F_WRLCK)` retrying `EINTR` with an immediate RAII drop guard calling `libc::fcntl(fd, F_SETLEASE, F_UNLCK)` on success; `ENOENT` fails closed to `Unknown` without scanning `/proc`, only `EAGAIN`/`EWOULDBLOCK` maps to `Open`, `0` maps to `Closed`, and every other errno or non-regular path — `EACCES`, `EPERM`, `EINVAL`, `EOPNOTSUPP`, `ENOSYS`, `EROFS`, `EBADF`, symlinks, FIFOs — falls back safely to `keeper-folder`'s AD-125 `/proc` walk, lazily snapshotted at most once per `release()` sweep). Guarded by `only_audited_open_probe_helpers_may_be_unsafe` in `keeper-daemon/src/tests.rs` (8 macOS + 2 Linux exact helpers). They can go once a safe, permissively licensed crate exposes `F_SETLEASE` and `sigaction(SIGIO, SIG_IGN)`.
