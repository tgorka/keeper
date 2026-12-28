# Egress surface

keeper is a **client only** — it has no server-side components. Optional observability
contacts PostHog only after the relevant local consent or an explicit synthetic study start.
This document is the canonical, diffable record of every network destination keeper contacts,
and it is enforced in two ways:

1. **In the app.** Settings → About renders the *live* egress list, computed in Rust from your
   actual signed-in accounts, model providers and local observability
   policy (`egress::compute_egress`, wired through `egress_list`). Entries derive from
   the same accounts, providers and consent/study state that control those
   features, rather than a hand-maintained account or folder list. The `api.beeper.com`
   and update-endpoint hosts are fixed constants surfaced by that live state
   (and single-sourced — see below).
2. **In releases.** The release workflow emits a per-release "Egress diff note" that diffs this
   file against the previous tag into the job summary (NFR-11, AD-23), so any change to where
   keeper sends traffic is visible on every release.

## What keeper connects to

| Destination | When | Why |
| --- | --- | --- |
| Each account's **Matrix homeserver** (e.g. `https://matrix.example.org`) | One entry per distinct homeserver you are signed into (duplicates collapse to one) | All Matrix protocol traffic — sync, sending, media, key backup, verification. |
| **`api.beeper.com`** | Only when at least one account is a Beeper account (by provider tag **or** by homeserver host `matrix.beeper.com`) | Beeper's unofficial email-code login and account service. Appears exactly once. |
| Each configured **model provider's host** (e.g. `localhost`, `127.0.0.1`, `gw.example.org`) | One entry per distinct provider *host* across Settings › Notes › *Model providers* (duplicates collapse to one), labelled *Model provider*; absent entirely when no provider is configured, which is how keeper ships | *Test* in Settings › Notes › *Model providers* against the Hermes, Ollama or OpenAI-compatible (`openai`) endpoint you typed. Notes currently runs lexical search only and sends no note text or search queries to any embedding provider. Only the **host** is shown — never the `/v1` path, a profile prefix, or a credential. See the provider chapter below, and `egress::remote_host`. |
| Each **organisation account destination** (e.g. `id.acme.dev`, `git.acme.dev`) | Only while an account is set up in Settings › Account (`~/.keeper/account.toml`); absent entirely without one, which is how keeper ships. One entry per distinct host the account's descriptor names: its identity provider and any endpoint it overrides, the address the setup link was read from (while keeper still knows it), the settings repository and its `api_base`, and in `oauth` mode the forge's own sign-in | Sign-in, token refresh and sign-out against the identity provider (the refresh also by keeper's background service, while it runs); fetch and push of your own directory in the settings repository; reading the descriptor once when you paste or open a setup link (HTTPS only, no redirects, 64 KiB cap). **This device's log** goes to no repository any more but to your agents server: the newest 512 KB of `keeper.log`, cut at a line, replacing `<device id>.log` in the drive `.keeper-logs` of your own domain, which you and whoever runs the server can read. Before it leaves, every line is scrubbed: your home folder is written as `~`, and URL user names and passwords, credential-named query and fragment parameters (`access_token`, `code`, `client_secret`, …) and `Authorization`, `Bearer` and `Basic` values as `***`. The rest of the log goes as it is — account and Matrix ids, device and microphone names, paths outside your home folder, error text. It goes once a day while **Send this device's log to your account daily** in Settings › About (`diagnostics.log_upload`) is on, which it is unless switched off, and whenever you press **Send log now** there. See `docs/account.md` § *This device's log*. Only the **host** is shown. The identity provider's discovery document may name further hosts (for example a `jwks_uri` on a CDN); those are the provider's choice and are reached only as it names them. See `egress::org_account_egress`. |
| **`github.com/tgorka/keeper/releases/...`** (the signed-update `latest.json` endpoint) | On a cadence while the app runs (about every 6 hours, starting 2 minutes after launch) while **Update automatically** is on, and on every "Check for updates" click. Off — the switch in Settings → About, or `update.auto = false` in a config file — leaves the click as the only time it is contacted | Signed auto-updates (NFR-12). Downloads are cryptographically verified against keeper's minisign public key before installing. |
| **`*.githubusercontent.com`** (GitHub's release-asset CDN) | While an update is downloading: either one the user chose to install, or one the background updater found while **Update automatically** is on | GitHub serves release files (the update binary) from its content-delivery network, which the `github.com` release URL redirects to. Disclosed so the egress list is exhaustive, not just the check endpoint. |
| **`api.github.com/repos/tgorka/keeper/releases/latest`** (the phone tier's release check) | Only on an iPhone or Android build, and only when the person presses **Check for updates** in Settings › About; listed there instead of the desktop updater's `latest.json`, which these builds never contact | Reads the latest release's tag, unauthenticated, with a 15-second timeout and a 1 MiB cap, to say whether a newer keeper is out (story 102.9, R464). Downloads and installs nothing — a new build is installed from the Mac. |
| **The agents server you run** (e.g. `agents.example.org`, `100.64.0.7:8790`) | Only while Settings › Agents & voice › *Agents server* (`agents.server_url`) holds an address keeper contacts — keeper ships none (D-4, AD-418); one entry, its host and its port when the address names one, never its path, however many of its databases this device holds; absent when the setting is blank or refused. Before this device is paired, the one request is the pairing below — to the address set, or to the server a scanned pairing link names once you confirm it, which is listed while that request runs (`Hq::contacting`); every other request waits for the pairing | `GET /databases` at every start and after pairing (which databases this device's token opens), `POST /pair/redeem` once with the code you typed or the QR you scanned and confirmed — authenticated with that one-time code, its answer carrying this device's token (`hq/mod.rs:1039-1083`, `hq/routes.rs:300-321`) — `POST /pair/start` when you press *Add a device*, `POST /clients/{id}/revoke` when you remove a device, `PUT`/`DELETE /clients/self/push-target` on a phone when its push gateway or endpoint changes (`docs/agents.md` § *A push from the agents server*), and per database: `<base>/<database>/sync` rounds (one at least every 5 s while paired, backing off to one a minute when the server cannot be reached) and one WebSocket at `<base>/<database>/realtime`, which carries the rows and presence — who is online, an answer as it streams, and, only while you switched on *Tell your other devices what this one uses* on this device's stone (`device.share_figures`, off by default), what this device uses, once a minute and in your own drive alone; an attachment's upload (`POST …/upload-grant`, then `PUT <base>/<database>/blobs/<blobId>` or a `PUT` to the link the server granted on that object store) before the message that names it, and its download when you open it; `POST <base>/<database>/files/download-grant` before each file of a drive this device fetches, those it fetches by itself for the search among them (the row below); and, on a phone, `GET <base>/<database>/push/item/{kind}/{id}` for the one item a push names. Every request after the pairing carries this device's token, which lives only in the keychain; the pairing carries the one-time code instead. Segment URLs the server hands out are fetched only on the server's own host and port. A file's or an attachment's bytes go to, and come from, only the object store the server names for that database (the row below); a URL naming any other host is refused. When the address changes or is cleared, the old host stays listed until its last request has ended. Once the server answers that it does not know the token (the device was removed, or another server answers at the address) keeper syncs nothing, after a restart too, and asks `GET /databases` with the token, after a second and then ever less often, every ten minutes at the most, until an answer knows the device again. Where somebody is signed in to the account it also tries to sign the device in, with `GET /auth/config` and `POST /devices/enroll`: once, and again beside those questions only while the answers look like another server's |
| **The object store your agents server names** (e.g. `store.example.org:9000`) | Only while this device holds a database whose server named a store for it; one entry per distinct host and port, never a path or a signed query | A presigned `PUT` of a file or attachment this device uploads, after the server granted it, and a presigned `GET` of one it opens, of a note, a plain text or, on a computer, a source file of your drives that this device does not have, by itself and for the search ([search.md](search.md) § *What is searched* and § *Source code*, D-48, D-68), or of a file of the organisation's model set the general domain names (story 121.3). No credential of this device goes with it: the link is the grant, valid at most 15 minutes. |
| **The push gateway you run** (e.g. `push.example.org`, `push.example.org:8443`) | Only on a phone, only while Settings › Notifications › *Push gateway* (`push.gateway_url`) holds an address keeper registers — `https://`, no user name or password, the push path — which is how keeper does not ship; one entry, the host and the port when the address names one, labelled *Push gateway — the agents server sends it ids for this device* | keeper itself never contacts it. It sends the address to the agents server as this device's push target (the row above, iPhone, `docs/ios.md` § *Push*), and the **agents server** sends it ids only — the database, the session, the kind and the item, never words — which it relays to Apple's push service. The phone reads the item from the agents server with its own token and shows only an approval waiting for you or your own agent's answer (`docs/agents.md` § *A push from the agents server*). keeper registers no pusher with a homeserver: one an older build registered is removed from each account (DW-E108-1). Only the host is shown, never the path. See `egress::push_egress`. |
| **Your UnifiedPush server** (e.g. `ntfy.example.org`) — Android | Only on Android, only after you confirmed a UnifiedPush distributor in Settings › Notifications and it gave keeper an endpoint (kept as `unifiedpush-endpoint` in the data directory); one entry, the endpoint's host and its port when it names one, labelled with the distributor by name and package — *UnifiedPush server of ntfy (io.heckel.ntfy) — keeper asks it, once per address, whether it is a Matrix push gateway; the agents server sends it ids for this device* | Unlike the iPhone's gateway, **keeper itself contacts it**, once per endpoint: `GET https://<host>/_matrix/push/v1/notify`, no redirects followed, 10 s, answer read up to 16 KiB — asking whether it is a Matrix push gateway (`agents::unifiedpush::discover_gateway`, story 98.4). The agents server's push uses that gateway shape. When it answers so, keeper sends that same address to the agents server as this device's push target, and the **agents server** sends it ids only, which it forwards to the distributor on this device; keeper reads the item from the agents server and shows only an approval waiting for you or your own agent's answer. keeper registers no pusher with a homeserver: one an older build registered is removed from each account (DW-E108-1). The endpoint's path and query are a secret (anyone holding them can post to this device) and are never shown. See `egress::unifiedpush_egress`, `docs/android.md` § *Push*. |
| **Your own T3 server on this device — loopback only, only while the companion is on** (e.g. `127.0.0.1:3773`) | Only while Settings' companion switch (`companion.enabled`, a device setting no file sets, off by default) is on and keeper speaks to the T3 server it found on this device; one entry, its loopback host and port; absent otherwise, which is how keeper ships. A host other than `127.0.0.1`, `::1` or `localhost` is never contacted as the companion | Your own coding-agent server, found, never started (D-50, CO/AD-1, CO/AD-2): its list of conversations and what the person does to them, keeper's own credential from its command line, and the companion window's sign-in. While the person shows the conversations of their other machines (D-124), the same server is also asked at `/mcp`, with a second credential for reading alone, and asks those machines itself over its own links: keeper contacts none of them. No redirect and no proxy are followed, and nothing leaves the machine. See `egress::compute_egress`'s `loopback` input. |
| **`us.i.posthog.com`** | Only when configured and a relevant local observability category is enabled, or an explicitly started synthetic study is active; all default off | Closed diagnostic/product observations, OTLP diagnostic records/traces, separately consented public remote configuration, or content-isolated synthetic study replay/heatmaps. No raw app log export. See the consent boundary below. |

### The agents' hosts

keeper runs no agent, so no agent's traffic is keeper's. The agents run in keeper-hq's containers
(`docs/agents.md`): what they reach — the model provider, the open web, the Paseo broker, MCP
servers — is keeper-hq's and its operator's to disclose, in keeper-hq's documentation and
makistack's `docs/runbooks/keeper-agents.md`. From keeper the agents destinations are the agents
server row and the object-store row above.

### What stands for something outside keeper adds none

A node of the map may stand for a web page, a repository, a bucket, a database or a place in a program
(`docs/decisions.md`, D-83). keeper contacts none of these addresses: not when one is added, nor while the map draws, lists,
searches or inspects it. A web page opens when you press it, in your browser, which makes the connection. An `s3`, `sftp`
or database address and that of a place in a program go, once you agreed, to the program your computer has for it, which
makes any connection (D-89, D-93). The live egress list therefore gains no row.

### The local socket hands what you list to programs you run

The local socket (`<data dir>/wire/wire.sock`) is not a destination keeper contacts. The live
egress list therefore gains no row when you switch it on.

Any program running as you on this computer can connect to the socket and read from the domains you
list in `wire.domains`, and from the group domains you list in `wire.group_domains`, which hold other
people's notes, files and agent conversations as well as yours. Once that program reads the data, it may send it anywhere, including to a
model provider. Settings states this directly:

> Everything in a listed domain becomes readable by every program running as you, and what a program reads it may send anywhere, a model provider included.

## Bridges add no distinct egress

Bridges (WhatsApp, Telegram, Signal, …) are Matrix **appservices** that run **server-side**,
reached *through* the homeserver. keeper's client talks to the homeserver, and the homeserver
talks to the bridge — so a bridge adds no distinct client egress. The homeserver entry already
covers it. keeper never contacts a per-bridge host directly, and the egress list never fabricates
one.

## A model provider is a destination you typed, disclosed as a host

Settings › Notes › *Model providers* keeps the OpenAI-compatible provider entries from Epic 61
(kept when Story 108.3a removed the ⌘9 bots). **Notes currently runs lexical (word) search only
and sends no note text and no search queries to any embedding provider.** Any endpoint listed here
**exists only because you typed it**: keeper ships no default
endpoint, no hosted model and no proxy of its own, so a fresh install has no provider row here at
all, and adding one in Settings › Notes › *Model providers* is the act that creates the
destination. Removing the provider removes the row on the next open, with no cache to go stale. Like the consent boundary below, this makes the destination explicit:
keeper sends only the declared feature's data to the listed server. Adding an AI
provider does not enable observability or approve AI analysis of diagnostics or replay.
The provider reasoning is recorded as `docs/decisions.md` D-4.

The row is **derived, never hand-written**. `EgressKind::ModelProvider` is computed by
`egress::compute_egress` from `providers::store::provider_base_urls`, read from the local
model providers store. It is reduced by `egress::remote_host` so the list shows
`gw.example.org`, not `https://gw.example.org/v1` and not `/p/<profile>/v1`. The base-URL grammar
in `providers::url` already refuses userinfo and a query string, so a credential cannot legally reach
this function from a provider row; it is stripped anyway, because Settings → About is a screen
people share and the row that leaks a token is the one written by a build whose grammar was
looser than this one. Two providers on one host are one entry, because they are one destination.

**A loopback or private-network host is the normal case here, and it is disclosed, not hidden.**
Ollama's documentation points every user at `http://localhost:11434`; Hermes' api-server binds
`127.0.0.1:8642` by default. A blocklist over private ranges — the standard SSRF advice for a
server accepting arbitrary URLs — would reject the endpoints the feature exists to reach, so
keeper answers the SSRF question the way it answers every other reach-outside question: by
disclosure plus an explicit user act. `providers::url::parse_base_url` accepts a loopback, private or
link-local host and marks it `is_private` so the surface can say which side of your network the
bytes stay on; the About list then shows `localhost` or `127.0.0.1` as a row like any other. A
row that reads `127.0.0.1` is the list telling you the bytes did not leave the machine, which is
a fact worth stating rather than a destination to suppress. What the grammar refuses is the set
of shapes that cannot be part of an honest disclosure at all: a non-HTTP scheme, userinfo, a
query string, a path beyond a profile prefix.

Because this file is diffed on every release, the release workflow's egress diff note fires on
this chapter's arrival, and that is the mechanism working as designed: a new *kind* of
destination is exactly the change the note exists to make visible. The derivation and its
reductions are unit-tested in `keeper-core::egress` — host-only,
de-duplicated, ordered before the update endpoint, and gone entirely
when the last provider is removed.

A *spoken* question does not reach this endpoint. It is a message to an agent in the agents'
database, written through `keeper_core::hq` (`docs/agents.md` § *Talking to an agent*), and the
model that answers it is the agent's, run by keeper-hq. The lock-screen banner that says what was
heard is a local notification posted by the app process with no trigger and no push
(`crates/keeper/src/voice_notify.rs:198-213`, `UNUserNotificationCenter` in-process; no APNs, no
token), so no row is added.

**Notes embeddings are off.** Notes currently runs lexical search only and never calls
`POST /v1/embeddings` — neither for background note indexing nor for search queries — even when
a model provider or embedding model setting is saved. On opening `.keeper/search.db` for
writing, keeper enables `PRAGMA secure_delete = ON` and attempts to scrub any previously stored
vectors, SQLite free pages (`VACUUM`), and pre-scrub WAL frames
(`PRAGMA wal_checkpoint(TRUNCATE)`), persisting pending state and retrying on subsequent
writable opens and writes whenever `VACUUM` or truncation fails or a concurrent reader holds a
snapshot. keeper ships no model, downloads no weights, and adds no destination (huggingface.co
and its kin are refused by D-4 and recorded as rejected in `research-notes-search-2026-09-19.md`
§5). A configured provider is contacted only when you press *Test* in Settings › Notes › *Model
providers*.

Since Epic 89 (AD-369, NFR-121) a provider may be of a third kind, `openai`: any
OpenAI-compatible endpoint, such as a CLIProxyAPI on your own tailnet. It adds **no row of its
own**. It is a provider row like the other two — the host of the base URL you typed, through the
same `egress::remote_host`, port and path dropped — and currently makes only `GET /v1/models`
requests when you press *Test* in Settings › Notes › *Model providers* (the dialect has no
health or version route, and `/v1/models` is the one route it cannot lack); Notes sends no
`POST /v1/embeddings` requests. No path
gains a profile prefix. keeper ships no default for it either (D-4): the endpoint is yours. What
the gateway does with a request — which upstream it forwards to — is the gateway's
configuration and not keeper's to disclose; keeper lists where *its* bytes go, and they go to the
host you typed. `egress::tests::an_openai_provider_discloses_exactly_its_host_once` pins the one
row.

## Screen recording adds no egress

Screen recording (the macOS recording phase, Epics 16–20) adds no network destination: the
`keeper-rec` capture sidecar and the recording UI contact **no network host**, and there is no
upload, share-link, or cloud affordance anywhere in the recording feature — recordings only ever
land in the local destination folder. A finished recording may be transcribed, on this Mac only
(D-29, next section). The per-release egress inventory diff for the recording phase is
therefore empty. Like the update endpoint, this is enforced by tests: source-scan audits fail
the build if a network API ever appears in the sidecar's Swift sources
(`keeper_rec_sidecar_sources_are_network_free` in the `keeper` crate) or a network call or an
upload, share or cloud affordance in the recording frontend (`zero-egress.test.ts`). With
diagnostics consent, the app shell (not the sidecar or the recording UI) counts a lost microphone
as one closed `keeper_recording_mic_lost` cause sent to the PostHog row already listed — see
[the observability consent boundary](#the-observability-consent-boundary); no destination is added.

## Transcription adds no egress

Epic 87 (D-29, AD-339…AD-350) transcribes recordings and any audio or video file, diarizes the
speakers and matches them against a voices bank — and it adds **no row** to the table above.

- **The engine runs in keeper's process, on this Mac.** Recognition, diarization and speaker
  embeddings are FluidAudio on the Neural Engine, through the vendored bridge at
  `tools/fluidaudio-rs/`. The app has no transcription server, no NAS option and no
  cloud fallback; where the Mac cannot transcribe, the app transcribes nothing. Beside the app, a drive's owner may have a
  server of their own hear that drive (D-117, off until they switch it on). It reads from and writes to the agents server
  and object store the drive syncs with already, and the program that opens a recording there has no network.
- **The engine never fetches.** It loads a model set only from `<data_dir>/models/`, and only
  when every file is present and the set is the one the config repository names now (a
  completion marker written last by a hydration that placed everything). FluidAudio's own
  download helpers (which reach Hugging Face) are never called by the bridge.
- **Models hydrate from the account's config repository**, under `_models/` (git LFS), through
  keeper's own LFS client, from the settings repository host the organisation account row
  already lists. Unlike a drive, the LFS endpoint is derived from that remote **only**: a
  `.lfsconfig` in the config repository is never read, so the repository credential never
  reaches a host the repository names. The object URLs are the ones that endpoint's batch API
  returns. Each file is checked against its sha256. Without an account there are no models,
  and Settings › Transcription says so.
- **Transcripts, voice clips, embeddings and dictionary terms are files** — beside the media, or
  in the drive the person marked as keeping voices — and leave the Mac only as that drive's
  sync already carries its files.

Enforced by `keeper-core/tests/transcription_on_device.rs` (NFR-105): it reads
`keeper_core::transcription`, the shell's `transcribe*.rs` and the bridge's Swift and Rust off
disk and fails on any network API token, and on any FluidAudio download entry point in the
bridge. Model downloads from the organisation's general domain (D-41, story 121.3) live outside that
set.

## Voice adds no egress

Talk mode (Epic 62 on the phone, Epic 63 on the Mac) turns speech into text, sends that text to
an agent as an ordinary message, and speaks the answer — and none of the three steps contacts a
network host the table above does not already name. The message is a row in the agents' database,
sent to the agents server row exactly as a typed message would be (`docs/agents.md` § *Talking to
an agent*). Recognition is Apple's on-device recogniser: every
request either port builds sets `requiresOnDeviceRecognition = true`, and the port checks the
recogniser's `supportsOnDeviceRecognition` before it builds one. Apple's recogniser will
otherwise fall back to Apple's servers, and that fallback would be a destination this file does
not name — so there is no server-fallback path in the code, not a disabled one. Synthesis is the
system's own voice, which needs nothing from the network. The wake phrase is matched in the same
on-device transcript and never leaves the device; it is stored as a setting, not sent anywhere.

When the device has no on-device model for its locale, keeper says so — on the phone,
*"on-device speech recognition for `pl_PL` is not on this phone — download that language under
Settings > General > Keyboard > Dictation Languages; keeper never sends your voice to a server"*,
and on the Mac the same sentence naming System Settings > Keyboard > Dictation — and does
nothing else. A recogniser that cannot run on the device at all (`supportsOnDeviceRecognition`
false) gets a distinct refusal that says no download will change it
(`keeper-core/src/voice/mod.rs:110-113`, `:145-147`). That sentence is not a fallback, it is
the refusal: the person is told which language to download and why keeper will not simply use
the network instead. Like the sidecar audit above, this is enforced by a source scan rather than
asserted: `voice_on_device` in `keeper-core`'s tests reads the voice modules of both crates off
disk — `keeper-core/src/voice/**` and every `voice*.rs` in the shell crate, picked up by prefix
so a new port cannot be left out (`keeper-core/tests/voice_on_device.rs:38-41`) — and fails the
build if a recognition request is ever built without the on-device flag, if the flag is ever set
to `false`, or if a network API appears in any voice module (NFR-50). The decision is recorded
as `docs/decisions.md` D-5.

The turn models (Epic 97, D-36) do not change that conclusion. The voice activity and end-of-turn
models are files from the account's config repository, fetched with the transcription models'
client from that repository's own LFS endpoint (*Transcription adds no egress*) — the phone now
makes that fetch too, for the turn models only, to the same host — and run on the device by
ONNX Runtime, loaded by path; nothing they are given leaves the device. ONNX Runtime's library
is downloaded from `cdn.pyke.io` by the build, never by the app
(`docs/constraints-and-limitations.md`).

### On this Mac

The macOS port (`crates/keeper/src/voice_macos.rs`, Epic 63, Story 63.4) adds no destination
either, and its position differs from the phone's in two ways worth stating: there is no
`AVAudioSession` on macOS, so keeper cannot lower other audio while it speaks and releases the
microphone instead (`voice_macos.rs:29-36`), and the microphone is held open by an App Nap
activity assertion only for as long as a capture is up (`voice_macos.rs:94-98`, `:1020-1023`,
`:1050`). Every request it builds sets the on-device flag (`voice_macos.rs:1085-1086`), after
`supportsOnDeviceRecognition` is checked (`voice_macos.rs:940-941`). Settings → About renders
the following lines, mirrored one-to-one from `MACOS_DISCLOSURE_LINES` in
`src/components/settings/about-section.tsx`; `about-section.test.tsx` reads this file from disk
and fails when the two lists differ. Edit both together or neither.

- Speech is recognised on this Mac itself and never sent to a server; a language whose on-device recogniser is not installed is refused, not uploaded.
- The microphone is open only while voice is on — after you press Talk, the hotkey or the tray item, or while it listens for your wake phrase — and the system microphone indicator shows it.
- Nothing is recorded or uploaded; what you said reaches only the agents server you configured, as text, for the agent you chose.
- keeper does not lower other audio while it listens or speaks, because macOS has no audio session that could; it stops listening while it talks instead.

The Android port (`crates/keeper/src/voice_android.rs` over `gen/android/…/VoicePlugin.kt`,
Epic 98, story 98.4) adds no destination either. Every recogniser it makes is
`SpeechRecognizer.createOnDeviceSpeechRecognizer`, after `isOnDeviceRecognitionAvailable`, fed
keeper's own capture through a pipe; the factory for a recogniser that may use a server never
appears in the app, and `voice_on_device` reads every Kotlin file of the app to keep it so. An
answer is read only by a text-to-speech voice that is installed and needs no network
(`Voice.isNetworkConnectionRequired`); a language with none is refused, as on the Apple
platforms. Android's language identifier is the system's text classifier, which may be a
vendor service, so the Android port detects no language and reads the answer in the
listening language.

### A spoken answer's language is decided on the device

Epic 64 (Story 64.2, AD-182, AD-183, AD-188) makes keeper choose a voice for the answer it reads
aloud, and that choice adds no destination. The answer's dominant language is detected by
`NaturalLanguage`'s `NLLanguageRecognizer`, a system framework with no network path: the port
allocates a recogniser, constrains it to the languages this device has voices for plus the
listening language, hands it the text and reads `dominantLanguage` back
(`src-tauri/crates/keeper/src/voice_macos.rs:1493-1518`; the same four calls on the phone,
`voice_ios.rs:1647-1670`). The constraint list is built in the core from the synthesiser's
own inventory (`keeper-core/src/voice/speech.rs:49-64`), so the text is classified only among
languages it could be spoken in, and the voice inventory it comes from is
`AVSpeechSynthesisVoice.speechVoices` read once on the device (`voice_macos.rs:1453-1472`).
**No answer text leaves the device to be classified.** Which voice speaks is then a pure
function over (detected, listening, voices) in `speech.rs:66-84`; a language with no voice is
refused with the download page named (`keeper-core/src/voice/mod.rs:165-168`), never spoken
in another language's voice and never sent anywhere to be spoken. The binding is
`objc2-natural-language 0.3.2` (`src-tauri/Cargo.toml:380`), and the on-device source scan
described above covers it: `voice_on_device` reads `voice_macos.rs` and `voice_ios.rs` off
disk and fails the build if a network API appears in either.

No request body changes for a spoken question. It is written as the words the voice turn heard,
with no metadata and no extra sentence, exactly as a typed message is
(`keeper-core/src/hq/spoken.rs:579-630`), so the agents server receives nothing a typed question
would not carry. Which language the answer is spoken in is chosen on the device from the answer's
own text, as above.

The audio level (Story 64.3, AD-186) never leaves the process either. The input tap that hands
every buffer to the recogniser also reads the same buffer's samples and computes an RMS in
place (`voice_macos.rs:1273-1289`; `voice_ios.rs:1355-1370`); a meter in the core smooths it
and lets at most one reading through every 40 ms, only when it moved
(`keeper-core/src/voice/level.rs:52-59`, `:90`). What crosses to the webview is one number in
`0.0..=1.0` on the existing voice channel — never samples, never a buffer — and nothing is
recorded or written to disk on the way. The recogniser still receives every buffer unchanged,
before the meter looks at it.

### The phone's record and the island add no egress

Epic 65 adds nothing to the table above (AD-196): the voice port's record is a bounded ring in
memory (`keeper-core/src/voice/events.rs:8-9`, `:26` — 200 entries, nothing written to disk,
read back by the `voice_events` command in `src-tauri/crates/keeper/src/voice_log.rs:81` and
shown under Settings › Agents & voice › *Voice* on the phone with the sentence "Kept in memory
only — nothing is written or sent", `src/components/settings/voice-section.tsx:46-47`), and the
Live Activity
is started, updated and ended from the app process with `pushType: nil`
(`src-tauri/crates/keeper/gen/apple/Sources/keeper/KeeperIsland.swift:76`) — no APNs push
for the activity and no push token for it; the app's push entitlement and App Group (Epic 98)
are for push — agents' approval requests and your own agent's answers, through the gateway row
above (`docs/ios.md` § *Push*) — never the island — so nothing about what the phone heard leaves
the device
(Apple, `Activity.request(attributes:content:pushType:)`,
`https://developer.apple.com/documentation/activitykit/activity`, and *Displaying live data
with Live Activities*, both read 2026-09-05; Epic 65, AD-194, AD-196). The `voice_on_device`
source scan described above picks up every `voice*.rs` in the shell crate by prefix
(`keeper-core/tests/voice_on_device.rs:38-56`), so the island's Rust side (`voice_island.rs`)
is inside the network-API scan without being named.

## The observability consent boundary

Epic 71 replaces the former unconditional no-telemetry claim with **no PostHog
collection or contact without the relevant local consent**. New and existing
installations default off. Rust owns consent, schema validation and normal-app
export; since epic 102 diagnostics and product statistics are synchronized account
settings (R462, below). Settings → About
discloses the configured ingestion host from the same live policy. The management
host `us.posthog.com` is used only by separate maintainer tooling, not by the app.

| Consent | What may leave | What it cannot enable |
| --- | --- | --- |
| Diagnostics | Closed readiness/interaction durations, a closed microphone-loss cause per recording (`removed`, `stalled` or `silent`), content-free operation traces, and — since epic 102 (R461) — every `WARN`/`ERROR` line keeper logs and every error the webview reports, as a `$exception` with level, target, file:line, a fingerprint and the message **redacted** (Matrix ids, emails, URL paths and queries, home-relative paths, hex runs ≥ 16, base64 runs ≥ 24, `syt_`/`phc_`/bearer tokens and values after `token=`/`key=`/`password=` removed; at most 1,000 characters); a line under an agent target leaves without its message | Unredacted text, stack payloads or a line's raw fields; an agent line's message or fields; the microphone's name or anything recorded |
| Product statistics | Closed events for opening the command palette or settings | Search text, command names, setting values, person profiles or account identifiers |
| Remote configuration | A request for the public `keeper-client-config` flag payload and a bounded support sentence | Collection, consent, security policy, destinations, grants, encryption changes or synchronized user preferences |
| Synthetic usability study | Replay/heatmaps of a separate synthetic surface after explicit per-session start | Normal-app DOM or real account, drive, note, agent or recording content |

Normal observations carry a random installation identifier, never a Matrix ID
or email, and no implicit cross-device identity. Payloads exclude messages,
filenames, local paths, notes, credentials, recordings, agent conversations,
normal-app URLs, arbitrary DOM attributes, console values and network bodies.
Recording sends no content and adds no destination, and on-device speech
guarantees are unchanged; the one recording signal is the closed microphone-loss
cause below, under diagnostics consent.

**Epic 102 (R461, R462) amends the above.** Diagnostics and product statistics
are now the account's synchronized settings (`telemetry.diagnostics`,
`telemetry.product_analytics`): on or off on one device is on or off on every
device of the account; a settings file pinning one wins over a local save,
and every account-layer change takes effect at once (R495, R496). An epic-71
per-installation "on" is adopted only once the account's settings are known
on the device, and only where the account has no value. Remote configuration and the installation
identifier stay per installation. Under diagnostics consent the redacted
problem records above leave; the destination is the same ingestion host. The
payload rules of the previous paragraph hold for everything else; for a
problem, "messages, filenames, local paths" means what survives the redactor:
text between the redacted spans, and paths that are not home-relative. Whole
rule and limits: [docs/observability.md](observability.md#telemetry-posthog-opt-in).

**Epic 100 (R381, as amended by R387) added** a closed `surface` property on
`keeper_interaction` — `slash_menu_opened`, `slash_menu_chosen`,
`launch_default_agent` — never the command, its arguments, the room or the
agent. Its rule that a panic is never counted is replaced by R461: a panic's
`ERROR` line leaves like any other, redacted. What is logged where, and what
leaves the device, is [docs/observability.md](observability.md).

**A lost microphone adds one closed count and nothing else:** when a recording
loses its microphone, the app shell sends `keeper_recording_mic_lost` with one
`cause` property — `removed` (unplugged, or its fallback failed), `stalled` (the
feed stopped) or `silent` (only digital silence arrived) — at most once per cause
per session, and only with diagnostics consent. It carries no duration, no
device name, no warning message, no path and nothing recorded; the destination
is the PostHog host already listed, and the recording sidecar itself still
contacts no network host.

**Transport still reveals metadata.** Direct HTTPS necessarily exposes the
client's source IP, request timing and ordinary connection metadata to PostHog
and its serving infrastructure. Disabling GeoIP/person enrichment does not
hide the IP from the transport. These are minimized content-free observations,
not a claim of anonymous networking; public project tokens are forgeable.

Admission is bounded to **60 admissions per minute**, not 60 observations:
one admission may generate multiple observations. The normal Rust exporter
uses a lazily created pooled HTTP client, at most three concurrent collector
requests plus one flags request, bounded deadlines/queues and no retries.
These exporter bounds do not describe the synthetic study SDK. Offline,
revoked and dropped observations are missing; opt-in counts are not all
installations or all people, and app readiness is not a claim of browser web
vitals or total Rust startup coverage.

Revocation stops future collection, discards queued unsent records and cancels
in-flight work as practicable. Bytes already transmitted cannot be recalled
by a local switch. A study has a separate session-local opt-in: real application
content is unmounted before study capture starts, and capture/outgoing study
requests stop before the real application returns. Ordinary diagnostics never
enable replay. Synthetic study observations are separate from production
metrics and must not inflate them.

No AI processing or Replay Vision is automatically approved. Metric proposals
and any future AI-analysis scope need separate human review; authoring a proposed
metric with an AI tool is not permission for PostHog to process user content with AI.
The provisioning workflow neither autoapproves metrics nor enables person enrichment.
See [the maintainer runbook](credentials.md#posthog-maintainer-runbook).

Any new destination or changed collection boundary must be reflected here and
in the live policy, and will surface in the release egress diff note.

## The update endpoint is a shared constant

The update endpoint appears in exactly two places, which must stay in sync:

- `src-tauri/crates/keeper/tauri.conf.json` → `plugins.updater.endpoints`
- `keeper-core::egress::EGRESS_UPDATE_ENDPOINT` (the value the egress list shows)

Changing the release repository or endpoint means changing both — and a unit test
(`egress_update_endpoint_matches_tauri_conf` in the `keeper` crate) fails the build if
they diverge, so the disclosed update host can never silently drift from the one the
updater actually checks. Likewise the `api.beeper.com` host is single-sourced from
`keeper-core::auth::BEEPER_API_BASE` (the same constant the Beeper login flow uses).
