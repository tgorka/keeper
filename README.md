<img src="favicon.png" alt="" width="84" align="right">

# Keeper

An open-source, Beeper-style universal messenger client built on [Matrix](https://matrix.org).
macOS-first, with iOS/iPadOS, Windows, Android, and Linux planned (single Tauri codebase).

Keeper is a **client only** — it connects to Matrix homeservers (including Beeper's) and to
[mautrix bridges](https://github.com/mautrix) you host yourself or run locally, in the same way
the Beeper apps do. No server-side components live in this repository. To self-host a
compatible homeserver + bridges, see [deploy/companion-stack](deploy/companion-stack/).

## Features (planned / in progress)

- Full messaging: text, media, files, emoji & reactions, voice/video (MatrixRTC, later)
- Local message archive: everything synced from bridges stored on-device (SQLite)
- Bridge management: connect to remote bridges, Beeper cloud bridges, and local/self-hosted
  bridges (bbctl-style)
- Multi-account: several Matrix accounts (e.g. beeper.com + self-hosted) at once
- Beeper-style UX: unified inbox, Spaces as network/room filters, favorites, command palette
- Drafts with explicit confirm-to-send, undo send (delayed dispatch window)
- The River: one map of every drive on this device, and a bar that searches all of them by words, by
  meaning and in Cypher, with ready questions for whoever does not know it ([docs/search.md](docs/search.md))
- Incognito mode (no read receipts / typing indicators), hotkeys, native notifications

See [docs/](docs/) and the BMAD planning artifacts in
[_bmad-output/planning-artifacts/](_bmad-output/planning-artifacts/) for the full product plan.

## Stack

| Layer     | Tech                                                               |
| --------- | ------------------------------------------------------------------ |
| Shell     | [Tauri 2](https://tauri.app) (Rust)                                |
| Matrix    | [matrix-rust-sdk](https://github.com/matrix-org/matrix-rust-sdk)   |
| UI        | React 19 + TypeScript + Vite + Tailwind CSS v4 + shadcn/ui         |
| Lint/fmt  | [Biome](https://biomejs.dev) (TS/JS/JSON), rustfmt + clippy (Rust) |
| Tests     | Vitest (+ Testing Library), cargo-nextest                          |
| Hooks     | [lefthook](https://lefthook.dev)                                   |

## Development

Prerequisites: [Rust](https://rustup.rs) (rustup fetches the version `rust-toolchain.toml` names), [Bun](https://bun.sh), Xcode CLT.

```sh
bun install          # installs deps + git hooks (lefthook)
bun run tauri:dev    # run the desktop app in dev mode
```

Quality gates (also run in CI and via git hooks):

```sh
bun run check        # biome + tsc + vitest
bun run check:rust   # cargo fmt --check + clippy -D warnings
bun run test:rust    # cargo nextest
bun run check:all    # everything
```

- `pre-commit`: Biome (auto-fix staged), rustfmt, secret scan
- `pre-push`: typecheck, clippy, frontend tests

CI also runs a required `iOS (compile check)` gate: compile-only (no signing, no simulator,
no Apple credentials), and it blocks PRs on failure. Reproduce it locally from `src-tauri/`:

```sh
cargo check --workspace --target aarch64-apple-ios
```

### Icons

Every raster the mark ships as is generated from
`src-tauri/crates/keeper/icons/mark.svg` — the app icon set Tauri bundles, the macOS tray
templates, the iOS AppIcon set, and the three root files `favicon.svg`, `favicon.png` and
`favicon.ico` (16/32/48/256, byte-identical to the bundled Windows icon). Do not hand-edit
them; re-cut the family, which checks its own output:

```sh
bun run scripts/gen-mark-icons.ts
```

## Credentials

This is an open-source repo — **never commit credentials**. Development credentials
(test Matrix accounts, etc.) live in 1Password and are read via the `op` CLI at runtime.
See [docs/credentials.md](docs/credentials.md).

## Process

The project is planned and driven with [BMAD](https://github.com/bmad-code-org/BMAD-METHOD):
research → product brief → PRD → UX → architecture → epics/stories → dev loop.
The v6 artifacts live in `_bmad-output/` (a frozen record, see its README); new planning
lives in the keeper-hq BMAD workspace.

## License

[Apache-2.0](LICENSE). Contributions are accepted under the same license, with a
[DCO](DCO) sign-off on every commit; see [CONTRIBUTING.md](CONTRIBUTING.md).
