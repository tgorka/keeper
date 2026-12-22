# Release runbook

keeper's current macOS release path builds an Apple-Silicon (`aarch64-apple-darwin`)
app and dmg on hesperia with an identity-based Apple Development signature. It is
**not Developer-ID-signed or notarized**: this project does not have the paid Apple
Developer Program credentials (D-1). `scripts/release-macos.sh` signs the updater
payload separately and uploads the app artifacts. The tag-triggered
`.github/workflows/release.yml` still attempts the Developer ID/notarized path,
but its credential gate fails here. keeper-agentd is no longer built here: it
lives in keeper-hq (Story 104.1), so the release carries no Linux agent host.

> **Apple Silicon only.** The pipeline builds `aarch64-apple-darwin`; Intel (`x86_64`) and
> universal binaries are intentionally out of scope (macOS-first). Intel Macs are unsupported —
> this is by design, not a regression.

## Required GitHub secrets

Configure these under **Settings → Secrets and variables → Actions**.

**These secrets are required for the CI Developer ID/notarized path, not for the
current hesperia release path.** The release job names every missing Apple secret
and fails instead of publishing an unsigned build. An ad-hoc signature is also
keychain-incompatible with a signed one: its identity changes on every build.

### Developer ID signing

| Secret | What it is |
| --- | --- |
| `APPLE_CERTIFICATE` | Base64-encoded Developer ID Application `.p12` certificate (the signing cert + private key). Export from Keychain, then `base64 -i cert.p12 \| pbcopy`. |
| `APPLE_CERTIFICATE_PASSWORD` | Password protecting the exported `.p12`. |
| `APPLE_SIGNING_IDENTITY` | The signing identity string, e.g. `Developer ID Application: Your Name (TEAMID)`. Tauri signs with this identity; it is intentionally **not** hardcoded in `tauri.conf.json`. |
| `KEYCHAIN_PASSWORD` | A password Tauri uses to create a temporary keychain on the runner to import the certificate. Any strong random value. |

### App Store Connect API-key notarization

| Secret | What it is |
| --- | --- |
| `APPLE_API_ISSUER` | App Store Connect API **Issuer ID** (a UUID from App Store Connect → Users and Access → Integrations → App Store Connect API). |
| `APPLE_API_KEY_ID` | The API **Key ID** for the notarization key. Passed to Tauri as the `APPLE_API_KEY` env var. |
| `APPLE_API_KEY_P8_BASE64` | Base64-encoded contents of the `.p8` private key file downloaded from App Store Connect (`base64 -i AuthKey_XXXX.p8 \| pbcopy`). The workflow decodes this to a file and points `APPLE_API_KEY_PATH` at it. Named distinctly from the `APPLE_API_KEY` env var (the Key ID) to avoid confusion. |

The API key must have at least the **Developer** role so it can submit for notarization.

### Signed auto-updates (updater keypair)

keeper ships signed auto-updates (Story 11.2, NFR-12): the app checks
`https://github.com/tgorka/keeper/releases/latest/download/latest.json`, downloads the update,
and **verifies it against a committed minisign public key before installing**. The public key
lives in `src-tauri/crates/keeper/tauri.conf.json` under `plugins.updater.pubkey`, so it is baked
into every build; the matching private key signs the updater artifacts at release time.

**The private key lives in 1Password** — `op://tg/keeper-updater-signing-key` — with the password
in the item's `password` field and the public half beside it. Read it with:

```sh
op read --no-newline "op://tg/keeper-updater-signing-key/credential"
```

> **This used to say the key must exist only in GitHub secrets, and that rule broke the updater.**
> A key nobody can read is a key nobody can use: when CI stopped being able to run (see the Apple
> gate below), the only copy of the signing key sat in a write-only secret, so no release could
> carry `latest.json` and every install's Update button failed with *"Could not fetch a valid
> release JSON from the remote"*. The key was rotated on 2026-08-05 (new fingerprint
> `F73E48FF43358CDF`) precisely because the old one was unrecoverable. A secret you cannot read is
> also a secret you cannot rotate, audit, or hand to a second maintainer.
>
> Rotating the keypair invalidates every **already installed** build, because the old public key is
> compiled into it: those copies must be replaced by hand once, from the dmg. After that the channel
> works again.

| Secret | What it is |
| --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY` | The minisign **private key** string. Mirrored into GitHub secrets so CI can sign if it is ever able to build; the readable copy is the 1Password item above. |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | The password protecting that private key. |

**To rotate the keypair (only when it has leaked, or when the current one is unrecoverable):**

```sh
bunx tauri signer generate --ci -p "<password>" -w /tmp/keeper-updater.key
```

1. Put the printed **public key** into `plugins.updater.pubkey` in
   `src-tauri/crates/keeper/tauri.conf.json` and commit it.
2. Store the **private key** and its password in the 1Password item, and mirror both into the
   GitHub secrets (`gh secret set`).
3. Delete the local key file. Then cut a release and **install it by hand once on every machine** —
   older builds cannot verify the new key.

**Producing a release, today.** `bun run release:macos v<version>` on the Mac, in a **GUI session**
— Terminal.app, not a bare ssh shell. Two steps read the login keychain and a non-GUI session
cannot: `codesign` fails with `errSecInternalComponent`, and `gh`, whose token lives in the keyring,
fails with `401 Unauthorized`. The script builds signed via `build-macos-signed.sh`, packs the
`.app` as the updater payload, signs it with the key from 1Password, composes `latest.json` and
uploads all four assets. Its final fetch checks that `/releases/latest/` still answers; while the
new release is a draft this is the **previous** version, not proof the new update is live.

**Driving it from the Linux box.** First merge the four-file version bump and tag
that exact main commit. The Mac build reads the login keychain, so dispatch it into
Terminal.app rather than a bare ssh shell. Stamp the merged checkout before syncing
to an isolated Mac build directory (do not publish a build stamped `-dirty`):

```sh
source scripts/lib/build-sha.sh && keeper_stamp_build_sha "$PWD"
rsync -az --exclude .git --exclude node_modules/ --exclude target/ --exclude dist/ \
  --exclude 'src-tauri/crates/keeper/binaries/' ./ hesperia:keeper-release/
ssh hesperia "osascript -e 'tell application \"Terminal\" to do script \"cd ~/keeper-release && scripts/release-macos.sh v0.10.4 2>&1 | tee /tmp/keeper-release-0.10.4.log\"'"
ssh hesperia 'tail -f /tmp/keeper-release-0.10.4.log'
```

Use a **draft** release while building. Nothing in CI makes one — the app job
fails before its upload (D-1), and the agentd job that used to make one left
with keeper-agentd (104.1) — so create it by hand right after pushing the tag
(`gh release create v0.10.4 --draft --verify-tag`; `--verify-tag` needs the
tag on the remote, so the push comes first). The tag build's Linux-side job
waits for that draft and attaches `keeper-cli` to it; the Mac
script uploads the app into it later and fails when there is none. A release
published before its `latest.json` is attached can temporarily break the
updater endpoint. The script names the repository explicitly because the
synced copy has no `.git`.
For the historical key rotation and manually reinstalled copies, see the
v0.6.5 release history. CI could produce updater artifacts itself if it had
the Apple signing and notarization material.

## How the workflow maps secrets to Tauri env

Tauri v2's macOS signer reads these environment variables automatically:

- `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `KEYCHAIN_PASSWORD` → code signing.
- `APPLE_API_ISSUER`, `APPLE_API_KEY` (the **Key ID**), `APPLE_API_KEY_PATH` (path to the decoded `.p8`) → notarization.

A dedicated step base64-decodes the `APPLE_API_KEY_P8_BASE64` secret into
`$RUNNER_TEMP/api_key.p8` before the build, and `APPLE_API_KEY_PATH` points at that file. The
`APPLE_API_KEY` env var itself carries the **Key ID** (from the `APPLE_API_KEY_ID` secret) — the
two are deliberately named apart so the file secret and the Key-ID env var never collide.
Hardened runtime is applied automatically by Tauri's signer; no entitlements file is required
(WKWebView JIT runs in its own system-entitled process).

## Recording sidecar (keeper-rec)

keeper spawns a first-party Swift capture sidecar, `keeper-rec` (SwiftPM package at
`tools/keeper-rec/`, Apache-2.0, aarch64-only). It is bundled via Tauri's `bundle.externalBin`
as `binaries/keeper-rec`, which Tauri resolves per-triple to `keeper-rec-aarch64-apple-darwin`.

Because `externalBin` binaries are copied into the app bundle as-is and must already carry a
valid signature before notarization (tauri#11992), the sidecar is **built and codesigned before
the app bundle** in the release workflow:

The Developer ID certificate is imported into a temp keychain, then `bun run rec:build` builds
the sidecar and `codesign --force --options runtime --entitlements
src-tauri/crates/keeper/keeper-rec.entitlements --sign "$APPLE_SIGNING_IDENTITY"` signs it with
the hardened runtime — all *before* the `tauri-action` step bundles and notarizes the app.

Locally, `bun run rec:build` is chained into `bun run tauri:dev` and `bun run tauri:build`, so the
sidecar is always freshly built into `binaries/` before Tauri consults `externalBin` (the built
binary is git-ignored, never committed). The CI `--no-bundle` build inherits the same chain.
`scripts/build-keeper-rec.sh` also codesigns the sidecar when `APPLE_SIGNING_IDENTITY` is exported,
which is how the local signed path reuses the same chain.

> **Dev-signing reality (DevEx, not a product blocker).** Local builds that exercise **real
> recording** need an **Apple Development certificate**, because macOS 15+ silently rejects
> ScreenCaptureKit for ad-hoc-signed binaries (Cap #1722). This affects only the live-capture
> path (Story 16.6, human-in-the-loop on real hardware); the `getCapabilities` handshake stub and
> the bundling/signing wiring build and run fine without a certificate.
>
> Use **`bun run tauri:build:signed`** (optionally `-- --install`) for a local build you will
> install and record with. An ad-hoc bundle's designated requirement is a bare `cdhash`, so every
> rebuild invalidates the macOS TCC grant and Screen Recording re-prompts forever; the signed
> script produces an identity-based requirement instead and fails loudly if it cannot. See
> [recording.md](recording.md#for-developers-dev-builds).

## keeper's background service (keeperd) on macOS

`keeperd` is the shell's fourth `externalBin` (story E03 S2): `scripts/build-keeper-cli.sh` builds
it on macOS (with `KEEPER_BUILD_SHA`, else the build-sha stamp) and stages
`binaries/keeperd-<triple>`, signing it like `keeper-cli` when `APPLE_SIGNING_IDENTITY` is set and
smoke-running it (`keeperd --bogus` exits 2). The bundle carries it as `Contents/MacOS/keeperd`, and
the LaunchAgent template `deploy/macos/dev.tgorka.keeperd.plist` as
`Contents/Library/LaunchAgents/dev.tgorka.keeperd.plist` (`bundle.macOS.files`).
`scripts/posthog/release-build.mjs` refuses a bundle without either.

The owner has **no Apple Developer Program membership** (2026-12-20), so there is no Developer ID
signature and no notarisation: macOS builds are made locally and signed ad-hoc (`codesign -s -`), or
with the keychain's Apple Development identity by `bun run tauri:build:signed`. The tag-triggered
workflow's signing jobs (Import Developer ID certificate, the `keeper-rec` and `keeper-cli` signing
steps, tauri-action's notarisation) need that membership and fail at their credential gate without
it; they are left as they are. `bun run cli:build` (`scripts/build-keeper-cli.sh`) already signs
`keeperd` with `--options runtime` whenever `APPLE_SIGNING_IDENTITY` is set, so the release job's step
"Build & codesign keeper-cli and keeper-web-host" signs it through that script. When a membership exists,
the places to look are that step's explicit re-sign loop (`for name in keeper-cli keeper-web-host`, which
names `keeperd` only if it should be re-signed there too) and `scripts/posthog/release-build.mjs`'s
executable list, which already names `keeperd`: an `externalBin` must carry its hardened-runtime Developer ID
signature before tauri-action bundles, or notarisation fails (tauri#11992). Login start does not depend on the
signature: the Settings switch writes a plain LaunchAgent naming `keeperd`'s path, never an
`SMAppService` registration, which would pin one build's signature
(`docs/constraints-and-limitations.md` § Should not do).

## What `commit=` and `sha_source=` mean

Every log starts with a `build_identity` line: `keeper <version> commit=<sha>[-dirty]
sha_source=<file|env|git|none> built=… profile=… target=…`. Read `sha_source` before trusting
`commit`: the sha is baked in by `src-tauri/crates/keeper/build.rs` from the first of four sources
that answers, and the field says which one did.

- **`file`** — the gitignored stamp `src-tauri/crates/keeper/build-sha.txt`, the primary channel.
  It is written by exactly one function, `keeper_stamp_build_sha` in `scripts/lib/build-sha.sh`,
  from the checkout a script actually runs in; `-dirty` means that checkout had uncommitted
  changes to tracked files. Four scripts call it before they rsync or build — `install-macos.sh`,
  `install-ios.sh` and `check-macos.sh` on the workstation, before the rsync; `build-macos-signed.sh`
  on whatever tree it builds — and where there is no `.git` to ask, the stamp is removed rather
  than left stale. The stamp is the build directory's only word about itself on purpose: the Mac's
  `~/keeper-check` has no `.git` (the three rsyncing scripts delete any leftover one before syncing),
  and a `git` probe there would answer for the dotfiles checkout at `~/.git` instead, which is what
  a build logged as `220f8bde27d2-dirty` on 2026-09-05. The library's header keeps the account.
- **`env`** — `KEEPER_BUILD_SHA`, which the install scripts also export; it is the fallback when
  the file is missing, not the other way round, because the export does not survive every hop of
  the iOS build.
- **`git`** — probed at build time from the tree's own `.git` (never a parent's). This is what CI
  builds say, and what a developer's `cargo build` says when there is no stamp. A stamp on a
  developer checkout is a statement made by the last script run and then left behind while the
  developer keeps committing, so `build.rs` asks `git` as well whenever it can and, when the two
  disagree, uses `git` and warns `keeper build sha: stamp <x> disagrees with git <y>; using git`.
- **`none`** — `commit=unknown`: no stamp, no export, no `.git`.

`build-macos-signed.sh` re-stamps only where `.git` exists; on the Mac's rsynced copy — where
`install-macos.sh` dispatches it and where `release-macos.sh` runs it by hand — it keeps the stamp
the workstation wrote and prints it, so a release names the commit the workstation was at when it
rsynced. `cargo` prints the same fact as `warning: keeper build sha <sha> from <source>` on every
build; a value that is not a sha is ignored with a warning rather than believed.

## How to cut a release

1. Ensure the merged `main` commit passed CI. For v0.10.4 the release tree is
   that commit, not a developer branch with additional unmerged commits.
2. Bump `package.json`, the workspace version in `src-tauri/Cargo.toml`, and
   `src-tauri/crates/keeper/tauri.conf.json` to the same version; regenerate
   `src-tauri/Cargo.lock` with `cargo update -w --offline`. Merge the version
   bump through its own PR and wait for its CI. Do not tag a tree whose manifest
   still names the preceding version.
3. Push an annotated `v0.10.4` tag at the merged bump commit, then create the
   **draft** for it at once: `gh release create v0.10.4 --draft --verify-tag`.
   The tag starts `Release`. Its macOS CI job fails its
   missing-notarization-material gate (D-1); that no longer matters to the
   rest. The `keeper-cli (x86_64-unknown-linux-gnu)` job runs independently
   of it: it first refuses a tag that disagrees with `tauri.conf.json`
   (`scripts/check-release-tag-version.sh`, the macOS job's own guard), then
   builds, packages with a `.sha256`, passes the privileged-credential scan,
   waits for the tag's draft until a 20-minute deadline
   (`scripts/attach-release-companion.sh`) and attaches to it. It never
   creates a release, refuses one that is not a draft, and re-checks the draft
   before every delete and upload (a re-run replaces its own earlier asset,
   by id, only on a draft; no `--clobber`). Those checks cannot see a
   publication in the seconds between a check and the request after it, so
   **do not publish before they finish**. If the draft came too late, re-run
   the failed jobs. Check they attached (`gh release view v0.10.4 --json
   assets`) before claiming the assets shipped. Every job and script that
   makes an asset also refuses one that holds a file of T3 Code, the companion's
   own program (`scripts/check-companion-not-shipped.py`,
   [companion.md](companion.md)).
4. Sync the same tree to hesperia (as above), build and upload the app through
   `release-macos.sh v0.10.4` in its GUI session, and check the actual app,
   updater archive, signature and dmg. Record the manual
   macOS gate evidence; the failed CI job is not evidence of a notarized app.
5. Review the egress diff, release notes, artifact inventory and the
   [credential gates](#observability-and-credential-release-gates) before
   publishing the draft. Publish only once `latest.json` exists, then fetch
   the unauthenticated `/releases/latest/download/latest.json` endpoint and
   verify that its version, URL and signing key ID match the built artifact.
   A missing app asset blocks publication.

   > **Auto-updates require the release to be published, not left as a draft.** The
   > updater endpoint is `.../releases/latest/download/latest.json`, and GitHub's
   > `/releases/latest/` only resolves to the newest **published**, non-prerelease
   > release — a draft is never "latest" and its `latest.json` is not reachable at that
   > URL. Until you publish, neither an installed app's "Check for updates" nor its
   > background updater (on by default, `update.auto`; it checks about every 6 hours)
   > will see the new release — it reports up to date or, transiently, an error.
   > Publish to make the update live.

   > **A published release reaches running apps by itself, and runs there by
   > itself.** With **Update automatically** on, installed apps download and
   > verify the new build in the background within about six hours, and then
   > restart themselves into it at the first moment nothing is lost: not while a
   > recording is live, not within half an hour of the install, and then only
   > overnight after a quiet spell or after several hours away. So a bad release
   > is not merely downloaded onto other people's machines — it is what they are
   > running by the next morning, with nobody having clicked anything. Publish
   > only what you would install.

## Egress diff note

Each release emits an **egress diff note** into the job summary (NFR-11, AD-23):
[`docs/egress.md`](egress.md) is the canonical, diffable record of every network destination
keeper contacts. The release workflow's "Egress diff note" step diffs `docs/egress.md` against the
previous tag (`git describe --tags --abbrev=0 "<tag>^"`) into `$GITHUB_STEP_SUMMARY` — so any
change to where keeper sends traffic is visible per release. On the first tag (no previous tag) it
publishes `docs/egress.md` itself as the baseline. This step needs the full-history checkout, so
the release checkout uses `fetch-depth: 0`.

## Release-time verification (requires the built artifacts)

For the current Mac-built release, verify the **downloaded** app's designated
requirement is identity-based and stable across rebuilds, not a cdhash-only
ad-hoc signature; inspect the updater tarball without macOS tar's AppleDouble
filtering, scan the extracted app for credentials, and match the manifest's
signature key ID against `plugins.updater.pubkey`. Do not describe this build
as Developer-ID-signed or notarized; `spctl` and stapler checks below apply
only if a future CI release actually has Developer ID and notarization:

```sh
codesign -dv --verbose=4 keeper.app
codesign -dr - keeper.app
# Future notarized path only:
spctl -a -t open --context context:primary-signature keeper.dmg
xcrun stapler validate keeper.app
```

## Observability and credential release gates

Public build configuration uses the existing Actions variables
`KEEPER_POSTHOG_HOST` and `KEEPER_POSTHOG_PROJECT_TOKEN`; local builds use
the tracked `deploy/posthog/client.env.1p` public-only template. Never use
the maintainer environment or a real PostHog personal/secure key for a build.
The trusted manual provisioning path is documented in
[credentials.md](credentials.md#posthog-maintainer-runbook).

**Every shipped build must carry that configuration, and the scripts enforce
it.** `build.rs` embeds the host and public project token through
`option_env!`, so a build that never saw the pair produces a binary which can
report nothing — no statistics, no diagnostics — regardless of what the person
using it later consents to. Both artefact paths go through
`scripts/build-macos-signed.sh`, which now refuses to build without them,
before Tauri runs. It takes the pair from the environment first and falls back
to `deploy/posthog/client.env.1p` plus `op read`; `scripts/install-macos.sh`
resolves the values on the driving workstation (environment, then the tracked
client file, then `gh variable get`) and passes them to the Mac, so a locked
1Password on the build host cannot silently produce a blind build. Until
2026-09-21 neither script supplied anything, and every locally installed
build was inert.

| Check | Scope and gate |
| --- | --- |
| CI `frontend`: provisioning and environment safety | `node --test scripts/posthog/*.test.mjs`, no credentials or live service; fixtures are not live API evidence |
| CI `build`: synthetic management-env canary | `POSTHOG_PERSONAL_API_KEY=KEEPER_PRIVILEGED_KEY_MUST_NOT_SHIP_71` is supplied only as a noncredential to the real app build; scanner requires absence from `dist`, the release `keeper` executable and staged `keeper-rec` |
| Release app pre-upload gate | `scripts/posthog/release-build.mjs` is tauri-action's build runner. It runs Tauri, requires real executable `Contents/MacOS/keeper` and `keeper-rec`, scans `dist` and all regular files in the actual uncompressed `.app`, and returns failure before tauri-action can upload assets |
| Release companion gate | The Linux keeper-cli job runs independently of the app job; it scans its packaged executable (`src-tauri/keeper-cli-x86_64-unknown-linux-gnu`) after packaging, then waits for the tag's hand-created draft and attaches it and its checksum (`scripts/attach-release-companion.sh`); no fallback release creation, and a non-draft release is refused |
| `posthog.yml` manual operations | Secret-free preflight verifies required `tgorka` reviewer and a single `main` branch policy before the protected personal-key job can start. Main-only trusted checkout and reviewed manifest hash required for apply/smoke. Not a PR status check; never runs with PR code |
| Egress release note | Diff `docs/egress.md` against the preceding tag and review all changed destinations/consent boundaries |

The scanner requires nonempty regular-file coverage **for each requested
root**; symlinks are skipped, and unreadable/missing roots fail. It checks
recognizable credential patterns and the synthetic canary, plus the updater
signing key's raw/decoded value when available in the release environment.
It does not print matched values, and it does not prove absence of unknown
credentials or detect every encoded representation.

**No compressed-bundle claim:** scanning a `.dmg` or `.tar.gz` as opaque bytes
is not an inspection of its contents. The automated gate scans the built
uncompressed `.app` that Tauri packages, not the compressed distribution
containers. Before human publication, mount the downloaded DMG read-only and
extract the downloaded updater tarball into separate temporary directories,
then run `bun scripts/check-client-secrets.ts <mounted-app> <extracted-app>`
and signing/version checks on those actual contents. Do not pass the archives
themselves as substitutes. For iOS, extract the IPA and scan `Payload/keeper.app`;
the compile-only iOS job is not a shipped-bundle credential check.

Before publishing:

- [ ] App dmg, updater archive, signature, and `latest.json` are uploaded and
  verified from their **downloaded, unpacked** contents. The local build is
  identity-signed but not notarized; record that distinction explicitly.
- [ ] The `keeper-cli` job of the tag's run attached its asset and `.sha256`
  sidecar to the draft; if it did not, re-run it or state its absence in the
  release notes rather than checking it off.
- [ ] The release notes state that git folder sync ended and what an existing
  install should do (linking `docs/sync.md`).
- [ ] Review the egress diff and confirm fresh-install default-off, separate
  category behavior, revocation and synthetic-only replay using real requests
  on each platform/surface claimed for this release.
- [ ] For changed PostHog resources, run reviewed `plan`, explicit `apply`,
  `verify`, repeated unchanged `apply`, and synthetic UUID/flag/all-Endpoint
  smoke. Record the exact commit and emitted manifest hash, not an old audit's
  digest. Metrics remain proposed; AI processing needs separate approval.

The coordinator's 2026-09-12 successful live apply/verify and UUID/four-Endpoint
smoke supersede the earlier missing-evidence audit. Later corrections still
need their own gates and live readback; this runbook is not a claim they ran.
Local `scripts/release-macos.sh` and owner/manual publication are separate
paths, not mechanically guarded by this CI runner. Their maintainer must run
the same pre-upload scans and release checks; never describe the workflow
as preventing a repository owner from overriding publication policy.

## Perf and reliability sign-off (SM-3)

Most performance and reliability gates are enforced automatically in CI (see
[`docs/performance.md`](performance.md) for the full gate table). Four of them cannot run unattended —
they need the built app, the webview, a live bridge session or a quiet reference machine — so measure and
record them **at release time on reference Apple Silicon hardware** with a realistically seeded
install (a 100k+-event archive; 1 and 5 configured accounts).

- [ ] **Full cold-start-to-interactive < 2 s (NFR-1).** With a seeded 100k+-event archive, cold-launch
  the app and measure the time from launch to an interactive inbox. Record the figure and confirm it
  is under 2 s. (CI only guards the offline local-init *subset*; this is the full figure — see
  [`docs/performance.md`](performance.md) → "Cold-start honesty".)
- [ ] **Idle memory — measure & flag (NFR-3).** Let the app settle to idle and record idle RSS with
  **1** account and with **5** accounts. Flag if over the assumed budgets (~300 MB / 1 account,
  ~500 MB / 5 accounts). These budgets are **ASSUMPTIONS awaiting owner confirmation**, so this is a
  measure-and-flag step, never a hard fail — see [`docs/performance.md`](performance.md) →
  "Idle-memory budgets".
- [ ] **Live induced bridge-drop reflected + notified ≤ 60 s (NFR-6).** Induce a real bridge-session
  drop (e.g. disconnect a bridged network's session) and confirm keeper reflects the disconnected
  state **and** surfaces one notification within 60 s. The CI logic tests cover the immediate
  disconnect-notice path; this live end-to-end check is what confirms the ≤ 60 s bar on real
  bridge grammars.
- [ ] **Offline search p95 < 200 ms at 100k+ events (NFR-2).** On the reference M1 (hesperia), with
  nothing else heavy running, run the reference gate (`cargo nextest run -p keeper-core --test
  archive_search_perf --run-ignored ignored-only --no-capture` from `src-tauri/`) on the release's
  revision and record its `nfr2-search gate=reference … pass=true` line. CI runs only the coarse 2x
  guard — see [`docs/performance.md`](performance.md) → "NFR-2: reference run and CI guard".

## iOS release checklist

The `iOS (compile check)` CI job (see below) only guards that the workspace compiles for
`aarch64-apple-ios`; it does not build, sign, or run the app. These items cover the rest of
iOS release hygiene and are checked by hand at release time.

- [ ] **IPA build path exercised (Story 15.3).** Run `bun run verify:ios-ipa` and confirm the
  unsigned IPA export succeeds, following the build recipe in [`docs/ios.md`](ios.md).
- [ ] **The IPA renders (AD-173).** Run `bash scripts/check-bundle.sh <path/to/keeper.ipa>` on
  the exported IPA and confirm it exits 0. A `--debug` build signs and installs like a real one
  and opens to a blank screen; the check refuses it, naming the cause (see
  [`docs/ios.md`](ios.md#the-build-that-installs-and-shows-nothing---debug)).
- [ ] **`docs/ios.md` current (Story 15.2).** Confirm [`docs/ios.md`](ios.md) is up to date and
  its `## Limitations` section is still one-to-one with the in-app "On this iPhone" disclosure
  (Settings → About).
- [ ] **NFR-15 cold-start measured and recorded, with owner-confirmation status.** Measure
  launch → interactive Unified Inbox on device and record the figure. The 3 s bar is an
  *authored* target only; note whether owner confirmation to make it release-gating has landed
  yet (PRD §13.8, Story 15.6) — never report this as a hard pass/fail.
- [ ] **No new egress endpoints (NFR-11).** Confirm the iOS build adds no new network egress
  endpoints beyond what [`docs/egress.md`](egress.md) already documents for desktop.

## Required status checks (branch protection)

Required checks are enforced via repository **branch-protection settings**, not YAML. A repo
admin must, under **Settings → Branches → Branch protection rules** for `main`, enable
"Require status checks to pass before merging" and mark these CI checks as required:

- **License firewall** — `cargo deny check licenses bans sources` (Rust) and the JS license gate (`bun run check:licenses`).
- **Frontend** — biome lint, `tsc` typecheck, vitest, and credential-free PostHog provisioning safety tests.
- **Rust** — `rustfmt --check`, clippy `-D warnings`, cargo-nextest.
- **Tauri build** — `tauri build --no-bundle` with a synthetic management-env canary, followed by credential exclusion over frontend assets, the app executable and staged recording sidecar.
- **iOS (compile check)** — `cargo check --workspace --target aarch64-apple-ios` (Rust, device-free compile gate; no signing/simulator).
- **Android (compile and debug APK)** — on `ubuntu-latest` with the image's SDK and NDK: `bun run check:android-graph`, `cargo check -p keeper -p keeper-core -p keeper-agent --target aarch64-linux-android`, then `tauri android build --debug --apk --target aarch64`, then the resolved-classpath licence scan (`./gradlew -q :app:dependencies` for the debug and release runtime classpaths, checked by `the_resolved_android_classpath_is_licensed`; docs/android.md § What Gradle resolves), the debug-signed APK (the runner's throwaway debug key) uploaded as the `keeper-android-debug-apk` artifact (Epic 98, story 98.3 #1; docs/android.md). No release signing in CI. Its first green run is owed on story 98.3's pull request.
- **Recording sidecar (gapless-concat, NFR-22)** — `swift test` on the `keeper-rec` package (rotation unit tests + the gapless-concat gate, fixtures generated on the runner; no capture hardware, no signing). Maps to the `recording` job in `ci.yml`.

These correspond to the `licenses`, `frontend`, `rust`, `build`, `ios`, `android`, and `recording` jobs in
`.github/workflows/ci.yml`. **CI is the license source of truth**: the JS gate scans the
installed `node_modules` tree, so run it via CI (which does a clean `bun install
--frozen-lockfile`) rather than trusting a local run against a possibly-stale tree. `bun run
check:all` includes `check:licenses` for local pre-flight, but the required CI check is what
gates merges.

> The cargo-deny gate runs `licenses bans sources`, not the bare `cargo deny check`: advisory
> (RUSTSEC) gating is deliberately excluded because the crate graph carries pre-existing
> `unmaintained` advisories for Linux-only gtk-rs GTK3 bindings that are irrelevant to this
> macOS-first app. Vulnerability/advisory gating is a separate, unstoried concern.
