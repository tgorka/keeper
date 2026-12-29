---
project_name: "keeper"
user_name: "Dev"
date: "2026-07-03"
sections_completed:
  [
    "technology_stack",
    "language_rules",
    "framework_rules",
    "testing_rules",
    "quality_rules",
    "workflow_rules",
    "anti_patterns",
  ]
status: "complete"
rule_count: 57
optimized_for_llm: true
---

# Project Context for AI Agents

> **This file is loaded into every agent request.** Coding agents (omp, Claude Code,
> Cursor) discover `AGENTS.md` by walking up from the working directory, so every
> line here is re-sent on every turn of every session — including the subagents
> that do most of the work. That is why it lives at the repository root rather
> than under `docs/`: for six weeks it sat at `docs/project-context.md`, where
> nothing auto-loaded it, and fleet telemetry measured agents working on keeper
> with **0 tokens of repo rules** against 15k tokens of generic skills.
>
> The cost is the discipline: a rule earns its place here only if breaking it is
> expensive and the code does not already prevent it. Everything that is merely
> useful belongs in `docs/` — `decisions.md` (frozen archive `D-1`..`D-103`) and
> `decisions/D-NNN-<slug>.md` (`D-104`+, checked by `bun run check:decisions`),
> `constraints-and-limitations.md`, `sync.md`, `sessions.md`, `release.md`,
> `settings-keys.md` — and an agent reads those on demand.
>
> `docs/project-context.md` is a symlink to this file: the BMAD automation globs
> `**/project-context.md`, and one file with two paths cannot drift.

_This file contains critical rules and patterns that AI agents must follow when implementing code in this project. Focus on unobvious details that agents might otherwise miss._

Keeper is an open-source, Beeper-style Matrix messenger client (Apache-2.0). It is a **client only** — no server-side components; the agents server it pairs with, keeper-hq, is a separate repository (D-37). macOS-first Tauri desktop app; iOS/Android/Windows/Linux later from the same codebase.

---

## Technology Stack & Versions

| Layer          | Tech                                                                                       |
| -------------- | ------------------------------------------------------------------------------------------ |
| Shell          | Tauri 2 (tauri 2.x, one Rust version, see `rust-toolchain.toml`), backend in `src-tauri/`       |
| Matrix core    | `matrix-sdk` 0.18 (features: `e2e-encryption`, `sqlite`, `sso-login`) + `matrix-sdk-ui` 0.18 |
| Rust runtime   | tokio 1 (`macros`, `rt-multi-thread`, `sync`, `time`), tracing, thiserror 2, serde/serde_json |
| Frontend       | React 19 + TypeScript ~5.8 + Vite 7, in `src/`                                             |
| Styling/UI     | Tailwind CSS v4 (via `@tailwindcss/vite`, no tailwind.config) + shadcn/ui (radix-ui, lucide-react, cva) |
| Package manager| **bun** (bun.lock; never npm/yarn/pnpm)                                                     |
| Lint/format    | Biome 2 (TS/JS/JSON/CSS), rustfmt + clippy (Rust)                                          |
| Tests          | Vitest 4 + Testing Library (jsdom), cargo-nextest (Rust)                                    |
| Hooks/CI       | lefthook (installed by `bun install`), GitHub Actions (macOS: Rust, iOS, recording, app; Linux: the rest, and Rust too) |

## Architecture Invariant (most important rule)

- **All Matrix logic lives in Rust.** State, sync, crypto (E2EE), and persistence (SQLite) are owned by the Tauri backend via matrix-sdk / matrix-sdk-ui.
- The React frontend is a **pure renderer of view models** received over Tauri IPC:
  - **Commands** (`#[tauri::command]` + `invoke`) for one-shot actions.
  - **Channels** (`tauri::ipc::Channel<T>`) for streaming updates (room list / timeline / sync status diffs).
- **Never** put Matrix protocol logic, crypto, or message storage in TypeScript. Never add `matrix-js-sdk` (or any Matrix JS lib) to the frontend. One source of truth: Rust.
- Keep the full message DB and state in Rust; the webview receives only view models for visible ranges.

## Critical Implementation Rules

### Rust Rules (src-tauri/)

- `unsafe_code = "deny"` (workspace lint). In `keeper-core` and all business logic: no
  `unsafe`, ever. In the `keeper` shell crate ONLY, a narrowly-scoped, function-level
  `#[allow(unsafe_code)]` is permitted for platform FFI that has no safe binding (e.g.
  iOS `NSURLIsExcludedFromBackupKey` via objc2), under these conditions: one function per
  concern, behind the `Platform` port, with a `// SAFETY:` comment citing the API contract,
  and listed in the audit inventory in docs/constraints-and-limitations.md. (Coordinator
  policy amendment, 2026-07-11, story 14.7.) The iPhone notification extension's crate
  `keeper-nse` may carry the same for its two C-ABI exports and nothing else (Epic 98,
  rung `agents-98-nse`), and `keeper-daemon` for the eight helpers of `macos_open_probe.rs`, which
  the window and `keeperd` share, and nothing else (D-42).
- `keeper-keyed` gives every database below the data directory its key (D-118) and may carry the
  twelve allowances K01–K12 of the same inventory and no other. A program that opens databases calls
  `keeper_keyed::begin()` first and tells how the data stands; no `ATTACH`, no `temp_store` but
  `MEMORY`, and a store that makes its own file says so (`keeper_keyed::JUST_MADE`).
- `keeper-graph-query` (the separate graph worker executable) may carry exactly the eleven
  function-scoped allowances U01–U11 in docs/constraints-and-limitations.md: six named
  exports and three safe callbacks without allowances (`scripts/check-graph-boundary.py`
  pins them and the reviewed bytes of `allocation.rs`/`native.rs`). Core, the graph client
  (`keeper-graph`), protocol and the headless command line (`keeper-cli`) stay unsafe-free,
  and Linux confinement uses safe bindings. Any additional item
  needs an independent inventory review and an owner decision (OD-1).
- `clippy::unwrap_used = "warn"` and clippy runs with `-D warnings`: **never use `.unwrap()` (or bare `.expect()`) in production paths.** Use `?` with `thiserror` error types; `expect` is tolerated only in tests and startup code that cannot proceed (e.g. `tauri::Builder::run`).
- `clippy --all-targets -- -D warnings` must pass — treat every clippy lint as an error.
- Use `tracing` for logging (not `println!`/`eprintln!`).
- Library crate is `keeper_lib` (see `[lib]` in Cargo.toml); app entry logic goes in `src-tauri/src/lib.rs`, not `main.rs`.
- New dependencies must pass the **cargo-deny license firewall** (`cargo deny check` from `src-tauri/`): permissive licenses only (Apache-2.0/MIT/BSD/ISC/Zlib/MPL-2.0…). **AGPL/GPL code must never be linked** — study AGPL projects (Element X, gomuks) for patterns only, never copy code.
- Model providers (Epic 61; Story 108.3a): every provider decision — URL grammar, wire, discovery, health, caps — lives in `keeper-core::providers` (notes search's embeddings, Settings › Notes › Model providers); `providers_ipc` in the `keeper` shell is a call site and decides nothing (AD-55/AD-56).
- The agents' runtime — turn loop, drive tool host, approvals, MCP, `run`, memory, attachments — lives in keeper-hq's `hq-agent` and **never comes back to keeper** (R-HQ-2; Story 108.3c). `keeper-agent` is the client half only: `sessions`, `promote`, `surface`, `zone::read_text`. The grants and tool policy left in `keeper-core::bots`, and the `keeper_core::agents` modules keeper-hq imports at its pinned revision (agentd, approval, console, drive — only the agents zone's `_drive.toml` reader its one-time import uses — drive_write, home, kvm, label, log, mcp, paseo, redact, run, screen, session, tier, web_search), stay until keeper-hq stops importing them: grep keeper-hq's `agent/` before deleting one (R-HQ-71). Their rules are keeper-hq's `AGENTS.md`, and an edit made to them here keeps them: a tool's path is carried verbatim through `keeper_paths::resolve` / `keeper_paths::plain_segments` / `keeper_paths::WriteScope::route`, never new path arithmetic (AD-65, AD-159); file content reaching a model is **data** under the not-instructions sentence (AD-159, NFR-48); no write is approved by a grant alone (AD-158, NFR-47). No agent's drive write is carried out by a device: an agent writes a drive in its own domain (story 120.2).
- A model capability keeper could not read is `None` (`BotModelVm.vision/tools/reasoning: Option<bool>`, the type `keeper-core::providers::discover` fills for the notes-search model picker), never `Some(false)` — an unknown capability offers the affordance with a warning; a `false` one hides it (AD-151).
- Voice (Epic 62, Epic 63): every decision — the turn state machine, the phrase grammar, when to ask for a permission, what armed listening costs, whether the port may record while it speaks (`may_record`), which platform noun and remedy a refusal names (`VoicePlatform`) — lives in `keeper_core::voice`; `voice_ios.rs` and `voice_macos.rs` in the shell are port implementations and decide nothing (AD-165, AD-175; D-5). `keeper-core` gains no platform `cfg` for it (AD-55).
- Speech recognition is on-device only: every `SFSpeech…RecognitionRequest` sets `requiresOnDeviceRecognition(true)` after `supportsOnDeviceRecognition` is checked, and a server fallback is a **refusal** (`VoiceUnavailable::NoOnDeviceModel` names the language to download; `NoOnDeviceRecognition` says the OS has no on-device asset for it, that the download *may* add one, and names the languages that run here), never a TODO — `voice_on_device` in `keeper-core/tests` scans `keeper-core/src/voice/**` and every `voice*.rs` in the shell crate (picked up by prefix, so a new port is scanned without editing the test) and fails on a `false` flag, a request without one, or any network token (NFR-50, AD-166). The language itself is `keeper_core::voice::locale::choose`'s answer over `voice.locale`, the system locale and the port's cached enumeration of `supportedLocales()`: an explicit choice that cannot run is refused, never silently replaced (Epic 63).
- Every voice surface exists on `voice_availability`'s answer alone — `unsupported` renders it away, any other refusal renders it with its sentence, unanswered renders nothing — and `CapabilitiesVm` has no voice field and gains none (AD-179; D-8). Never gate a voice control on a capability flag.
- The wake phrase is armed by a person while keeper is in front and never by keeper itself; iOS refuses to start the microphone from the background, so no code may pretend to (AD-168; D-5). What stops listening and what it costs is `LISTENING_LIMITS`, one `const`, rendered beside the switch and nowhere else (AD-169).

### The shell crate on Linux compiles its Linux half only

- With the WebKitGTK/GTK/libsoup/D-Bus development packages installed (`docs/linux.md` § Build), `cargo clippy -p keeper --all-targets` and `cargo nextest run -p keeper` run on Linux, and CI's `Rust (Linux: the app shell)` job gates them. That compiles every `cfg(target_os = "linux")` and shared line of `crates/keeper/**` — **never** a `cfg(target_os = "macos")` or iOS block. Without those packages `gio-sys`/`glib-sys` fail in their build scripts before any keeper code is reached. Do not read a clean `cargo nextest run -p keeper-core -p keeper-paths` as a clean workspace.
- **The whole local gate is:** `cargo nextest run --manifest-path src-tauri/Cargo.toml -p keeper-core -p keeper-paths -p keeper-folder -p keeper-ports -p keeper-replica -p keeper-testkit -p keeper-graph -p keeper-accounts-api -p keeper-runtime-api -p keeper-app-api -p keeper-graph-api -p keeper-runtime` (and `cargo clippy` over those crates), plus the frontend (`bun run check`), plus the shell crate's Linux half above where the packages are installed. **Every `cfg(target_os = "macos")` block under `crates/keeper/**` — the macOS port implementations, the socket's macOS start (`run()`'s lock, `run_refused`), voice, recording — is gated only by CI's `Rust (fmt, clippy, test)` job on `macos-latest` or by `bun run check:rust:macos` against a Mac (`scripts/check-macos.sh`).** A story that edits a macOS block and reports "tests green" from Linux has reported everything but its own change.
- Therefore, when a story changes a `keeper-core` signature that the shell crate calls — a removed `From` impl, a renamed variant, a new required trait method — **grep `crates/keeper/src` for every caller and update it in the same change**, and say in the report that the shell crate was updated by inspection, not by compilation. Epic 63 shipped a real compile break this way: story 63.3 removed a `From` impl and `voice_authorize` in `crates/keeper/src/voice_ipc.rs` kept calling it; the local gate stayed green and a later story found it by reading, not by building. The macOS voice port (`crates/keeper/src/voice_macos.rs`) was written on this host and has never been compiled anywhere — DW-228 names the commands that close that.
- Before claiming a shell-crate change is verified, either run `bun run check:rust:macos` (needs a reachable Mac with Xcode, Rust and rsync) or say plainly that its macOS half awaits CI's macOS job. A Linux build proves the Linux half and the shared code, nothing under a macOS `cfg`.

### TypeScript / React Rules (src/)

- TypeScript `strict` mode; `noUnusedLocals`/`noUnusedParameters` are errors.
- Biome enforces: `noExplicitAny` (error — no `any`), `useImportType` (use `import type` for type-only imports), `useConst`, no unused imports/variables.
- Formatting (Biome, not Prettier): 2-space indent, 100-char lines, double quotes, semicolons, trailing commas.
- Path alias `@/*` → `./src/*` — use `@/lib/utils`, `@/components/ui/...` instead of relative walks.
- React 19 function components only; shared hooks in `src/hooks/` (kebab-case filenames like `use-mobile.ts`), utilities in `src/lib/`.
- `src/components/ui/` is **shadcn-generated code**: add components via the shadcn CLI, don't hand-write them there; it has relaxed lint rules (biome overrides) and is excluded from test coverage. Do not import app business logic into it. `src/index.css` is excluded from Biome.
- Use `cn()` from `@/lib/utils` for conditional class names; Tailwind v4 CSS-variable theming (configured in `src/index.css`, no `tailwind.config.*`).

### Testing Rules

- Frontend: Vitest with globals + jsdom; tests **colocated** as `*.test.ts(x)` next to the source (e.g. `src/App.test.tsx`); setup in `src/test/setup.ts` (jest-dom). Use Testing Library queries, not DOM poking.
- Rust: unit tests in `#[cfg(test)]` modules; integration tests in `src-tauri/tests/`. Runner is **cargo-nextest** (`bun run test:rust`), not plain `cargo test`.
- Coverage excludes `src/components/ui/**` and `src/test/**` — don't write tests for generated shadcn components.

### Quality Gates (must pass before done)

- `bun run check` — biome lint + tsc typecheck + vitest.
- `bun run check:rust` — `cargo fmt --check` + `clippy --all-targets -- -D warnings`.
- `bun run test:rust` — cargo-nextest.
- `bun run check:all` — everything. Run the relevant gate after any change; CI runs all of them plus a `tauri build --no-bundle`.
- lefthook hooks enforce these locally: pre-commit (biome auto-fix on staged files, rustfmt check, secret scan) and pre-push (tsc, clippy, frontend tests). Never bypass with `--no-verify`.

### Development Workflow Rules

- **English everywhere**: code, comments, docs, commit messages, UI strings.
- Commit subjects: conventional-ish imperative mood ("add room list stream", "fix timeline pagination"), lowercase, no trailing period.
- **Never commit secrets.** Dev credentials live in 1Password, referenced via `op://` URIs in `.env.1p`; run with `op run --env-file=.env.1p -- <command>`. See `docs/credentials.md`. The pre-commit hook scans for private keys and Matrix access tokens (`syt_...`) — real values must never appear in the repo.
- Package management with bun only: `bun install`, `bun add`, `bun run <script>`.
- BMAD (v7 since 2026-12-17): new planning for keeper lives in the keeper-hq BMAD workspace (a checkout points at it with `git config bmad.workspace <path>`, never committed) as `program-*`/`initiative-*`/`epic-*` folders with `tickets/tickets.toml` (`bmad-agent-po`), built with `bmad-build`. The skills are committed in `.agents/skills/` (`.claude/skills/` links to them), pinned by `skills-lock.json` and changed only through `npx bmad-method update` and `bmad setup`; config is `_bmad/config.toml` plus the team layer `_bmad/custom/`. This repository's `_bmad-output/` is the frozen v6 record: cite it, never edit or move it. Durable project docs go in `docs/`.

### Critical Don't-Miss Rules (anti-patterns)

- ❌ No Matrix/crypto/persistence logic in TypeScript — Rust owns it all.
- ❌ No `.unwrap()` in Rust production code paths.
- ❌ No `any` in TypeScript; no plain `import` where `import type` fits.
- ❌ No AGPL/GPL dependencies (Rust or JS) — cargo-deny will fail the build; the same policy applies to npm deps.
- ❌ No hand-edits that fight Biome/rustfmt formatting — run the formatters instead.
- ❌ No secrets, tokens, or homeserver credentials in code, tests, fixtures, or docs.
- ❌ Don't shuttle large payloads (media, full timelines) through IPC as JSON/base64 — stream view models for visible ranges; media should use a custom URI scheme handler from the Rust cache. **Android alone is excepted** (the owner, 2026-12-27): Tauri hands a command no request body there, so bytes may cross the IPC as base64, made by `src/lib/ipc/binary-body.ts` and read by `keeper/src/ipc/binary_body.rs`, which refuses it on every other system. Everywhere else bytes go as a raw body or by a URI scheme. The exception goes once Tauri hands over raw bodies on Android.
- ❌ Don't hold message/room state in a JS store as the source of truth — frontend stores mirror Rust view-model streams only.
- ❌ Transcription (Epic 87, D-29) is on this Mac only: engine decisions live in `keeper_core::transcription`; the shell's `transcribe_*.rs` port decides nothing; no network API or model download in the engine path (`keeper-core/tests/transcription_on_device.rs`); models come only from the organisation's general domain; the voices bank is written only on a person's confirmation.
- ❌ Git folder sync ended (D-46): never re-add `keeper-sync` or `keeper-syncd`; `bun run check:sync-retired` refuses re-adding them.

---

## Usage Guidelines

**For AI Agents:**

- Read this file before implementing any code.
- Follow ALL rules exactly as documented.
- When in doubt, prefer the more restrictive option.
- Update this file if new patterns emerge.

**For Humans:**

- Keep this file lean and focused on agent needs.
- Update when the technology stack changes.
- Review periodically for outdated rules and remove rules that become obvious.

Last Updated: 2026-09-03

## Git workflow (automation sessions)

- Commit on the branch that is checked out when the session starts. Do NOT create new
  branches, switch branches, push, or rewrite history — the bmad-loop orchestrator and the
  human coordinator own branch topology and pushing.
