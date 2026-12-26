# The Rust version

`rust-toolchain.toml` names one exact version. rustup takes it from there on every machine, CI does through
`scripts/ci-rust.sh`, and so does the release. No workflow installs a Rust of its own.

It was `stable` until 2026-12-26, which meant another version on each machine: GitHub's runners had 1.101.0 as soon as it was
out, the Linux machines that run the gates 1.100.1, a Mac 1.99.1. So `main` was red on a lint that no gate could see.

## Raising it

Raising it is a change of its own, with nothing else in it. Whoever raises it:

1. Agrees on a time with whoever keeps the order of the gates, and says it beforehand. Every compile cache is void after it, so each
   machine compiles all of keeper once more. A quiet night is right.
2. Looks for what the new version minds, without changing anybody's default:

   ```sh
   rustup toolchain install <version> --profile minimal -c clippy
   cd src-tauri && cargo +<version> clippy --workspace --all-targets --keep-going -- -D warnings
   ```

   That is this machine's code. What is for macOS, iOS and Android alone is seen by CI's jobs, or with `--target`.
3. Mends that first, in a change that both versions accept.
4. Then changes `channel` in `rust-toolchain.toml` and runs the full gate. After the merge, reads the Mac's Rust job, iOS and
   Android on `main`.

5. Tells whoever builds for other targets: a target belongs to one toolchain. Those in the file come by themselves; any other
   (`x86_64-apple-darwin` to lint a Mac's code on Linux, say) needs `rustup target add` in the checkout again.

The default Rust of a machine (`rustup default`) has no part in it, and no script changes that. `RUSTUP_TOOLCHAIN`, or a
toolchain's own `bin` early in `PATH`, wins over the file; `scripts/check-rust-version.sh` refuses that, before clippy in the
push hook and in CI.
