# Release runbook

keeper's current macOS release path builds an Apple-Silicon (`aarch64-apple-darwin`)
app and dmg on hesperia with an identity-based Apple Development signature. It is
**not Developer-ID-signed or notarized**: this project does not have the paid Apple
Developer Program credentials (D-1). `scripts/release-macos.sh` puts the app and
the updater payload into the release's draft, and the owner signs and publishes it
with `scripts/sign-release.py`. The tag-triggered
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

**Whoever holds that private key decides what installed apps become**, usually by the next morning and
with nobody clicking anything. So it is the owner's alone: an SSH key (Ed25519) named `keeper-updater` in
the owner's own 1Password vault. It never leaves 1Password, not even to sign: 1Password's SSH agent signs,
on Linux and on macOS. No CI job and no build script can reach it, and nothing in this repository reads it.

**Set 1Password to ask every time** (*Settings → Developer → SSH agent → Ask for approval*). Its default
asks once for each app and then lets every program in that app sign for hours; an agent in the next tab of
the same terminal is such a program. The script stops when 1Password signs faster than a person can answer.
A release is **exactly two** questions, and 1Password never says what it signs: refuse a third one, and any
about this key that comes while the script is not running. The setting holds for every SSH key on that
machine, so git and ssh ask too; it can go back afterwards.

`scripts/sign-release.py` is what the owner runs, **from a checkout of their own that nobody else writes to**:

```sh
scripts/sign-release.py try       # signs a line of text: does signing work on this machine?
scripts/sign-release.py key       # the public half, for plugins.updater.pubkey
scripts/sign-release.py v0.15.0   # shows the release, asks, signs, publishes
```

It shows the version, the tag's commit, the changes since the last release and the checksums, and signs
only after the owner has typed the version. It believes no release that a key of the owner's has not
signed; while the last one is signed with the key before this one, it counts the changes from
v0.14.3, so whoever may publish cannot shorten the list. It stops when the tag's commit is not on
`main`, when the app in the draft is another version, names another commit or a changed tree, or
carries another key than its tree says, when the release would teach apps a key that is not the owner's, when
the draft is already public or not newer, and when anything in the draft changed while the owner looked.

It signs no archive that somebody else has packed: it reads the app out of the draft's archive, looks at it,
packs the same files anew and signs that. Python and the updater can be made to read two different apps
from one odd archive, and there is no end to the ways. So the archive in the published release is not byte
for byte the one `release-macos.sh` made; the script shows both checksums.

**What the owner's yes does not cover:**

- that the app was really built from the commit it names, or checks updates with the shown key alone. Both
  are looked for in the program as text, which catches a wrong build and not a dishonest one. Only a second
  build from the commit would;
- taking a signature back: once made, it is good for that app for as long as apps know the key;
- the dmg, `keeper-cli` and the Linux archive: only the app that updates itself is signed;
- going back: whoever may change releases can offer apps an older signed version under a newer number;
- a program that runs as the same user and changes `gh`, `op` or 1Password's agent settings. Sign from an
  account in which no agent has a shell, when there is one.

**To change the key.** Installed apps check with the key that was baked into them, so the change needs one
release in between:

1. In 1Password make a new SSH key, Ed25519, named `keeper-updater`, in the owner's own vault; turn on
   *Settings → Developer → Use the SSH agent* and *Ask for approval: every time*.
   `scripts/sign-release.py try` must show the fingerprint that 1Password shows at the item, and ask twice.
   `scripts/sign-release.py key` prints the line for `plugins.updater.pubkey` in
   `src-tauri/crates/keeper/tauri.conf.json`. This line decides whom apps trust, so the owner compares it
   with 1Password before it is merged. Merge it as the last change before the next release.
2. Cut the next release as always. `sign-release.py` sees that installed apps still know the old key, says
   `NEW KEY` and signs this one with the old key. For the first change it reads the item
   `keeper-updater-signing-key` in the owner's vault, in memory only. Use Linux for this one: Apple's Python
   may lack what opens it. **An app built from `main` after step 1 knows only the new key and refuses this
   one release:** install it there by hand, from the dmg. The releases after it update by themselves again.
3. Every later release is signed with the new key. An app that missed the release in between cannot update
   itself any more and needs the dmg once. Then delete the old key.

If the old key is lost, step 2 is impossible, and every installed copy needs the dmg once. That happened on
2026-08-05, when the only copy was a write-only GitHub secret.

**Producing a release, today.** `bun run release:macos v<version>` on the Mac, in a **GUI session**
— Terminal.app, not a bare ssh shell. Two steps read the login keychain and a non-GUI session
cannot: `codesign` fails with `errSecInternalComponent`, and `gh`, whose token lives in the keyring,
fails with `401 Unauthorized`. The script builds via `build-macos-signed.sh` (Apple's
signature), packs the `.app` as the updater payload and uploads it with the dmg into the release's
**draft**, without the updater's signature. The owner's `scripts/sign-release.py v<version>` adds the
`.sig` and `latest.json` and publishes.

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
script uploads the app into it later and fails when there is none. **Never publish
a draft by hand:** without its signature and `latest.json` every installed app gets
an error, and `sign-release.py` publishes it once it is signed. The script names the repository explicitly because the
synced copy has no `.git`.
For the historical key rotation and manually reinstalled copies, see the
v0.6.5 release history.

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
   updater archive and dmg. Record the manual
   macOS gate evidence; the failed CI job is not evidence of a notarized app.
5. Review the egress diff, release notes, artifact inventory and the
   [credential gates](#observability-and-credential-release-gates). Then **ask the
   owner**, who signs and publishes it with `scripts/sign-release.py v0.10.4`. No agent
   does this step or publishes a draft in another way.
6. Fetch the unauthenticated `/releases/latest/download/latest.json` endpoint and
   verify that its version and URL match the release.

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

- [ ] App dmg and updater archive are uploaded (`sign-release.py` adds the signature and `latest.json`) and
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
- **Frontend** — on `ubuntu-latest`: biome lint, `tsc` typecheck, vitest, and credential-free PostHog provisioning safety tests.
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

### One commit to its end

On `main` only the newest commit waits for the machines, so a commit can be passed over and never get a
macOS or iOS result. A commit that is to go on a device needs one. Start its run by hand; no later
commit takes the place of a run started this way:

```sh
# the newest commit of main
gh workflow run ci.yml --ref main
# an older one: a run by hand takes a branch, not a commit
gh api repos/tgorka/keeper/git/refs -f ref=refs/heads/ci/<short sha> -f sha=<full sha>
gh workflow run ci.yml --ref ci/<short sha>
```

- The commit has to hold the `workflow_dispatch` trigger itself (`main` since 28 December 2026); GitHub
  refuses an earlier one.
- Write into the pull request which commit the run was for, and its link. Delete the branch when it is over.
- It does not bring a machine. When GitHub has none, a macOS job ends as cancelled after about half an hour
  ("not acquired by Runner"). That says nothing about the commit: once the run is over, repeat only those
  jobs with `gh run rerun <run id> --failed`, as often as it takes.
- It asks for four more macOS jobs, and GitHub runs at most five at a time. Use it for such a commit alone.

> The cargo-deny gate runs `licenses bans sources`, not the bare `cargo deny check`: advisory
> (RUSTSEC) gating is deliberately excluded because the crate graph carries pre-existing
> `unmaintained` advisories for Linux-only gtk-rs GTK3 bindings that are irrelevant to this
> macOS-first app. Vulnerability/advisory gating is a separate, unstoried concern.
