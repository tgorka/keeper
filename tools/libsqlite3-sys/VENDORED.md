# libsqlite3-sys — keeper's vendored copy

This directory is `libsqlite3-sys` **0.39.1**, the C binding under rusqlite 0.41,
exactly as crates.io serves it, with one changed line. keeper uses it through
`[patch.crates-io]` in `src-tauri/Cargo.toml` (D-39, D-118).

- upstream: <https://github.com/rusqlite/rusqlite> (`libsqlite3-sys`)
- copied from: the crates.io package `libsqlite3-sys-0.39.1.crate`,
  sha256 `14a5f01b87b92705d07b433c06f96cbc764637d81a0bffb5734ce17cf0f9a2b3`
- licence: MIT (`LICENSE`, unchanged); the SQLite inside is in the public domain
- left out: `Cargo.lock`
- added: this file and `PUBLISHED.sha256`

## The change

In `Cargo.toml`:

```diff
@@ -111,7 +111,7 @@
 [build-dependencies.sqlcipher-src]
-version = "=419.0.6"
+version = "=421.0.0"
 optional = true
```

## Why

A program that links `keeper-keyed` gets SQLCipher in place of plain SQLite, for its plain
databases too. The version pinned upstream is SQLCipher 4.19 over SQLite 3.53.4, which lacks
the fix of CVE-2026-119375 (RUSTSEC-2026-0502): a forged log beside a plain database makes it
hand out the text of another table. 421.0.0 is SQLCipher 4.21 over SQLite 3.54.1, the very
version the plain build of this crate carries, so nothing changes for a person whose data is
plain.

The bindings in `sqlcipher/` are upstream's, of 3.53.4. 3.54.1 takes no function or constant
away. Their constant `SQLITE_VERSION` still says 3.53.4: ask `rusqlite::version()`.

## What watches it

- `bun run check:sqlcipher-pin` compares every file with the published package and the lock
  with the one `sqlcipher-src` that is allowed.
- `keeper_keyed::begin` asks the linked library itself when a program starts.
- `cargo deny` watches `sqlcipher-src`, but not this copy: nobody warns about
  `libsqlite3-sys` 0.39.1 any more.

## When it can go

When rusqlite 0.43, matrix-sdk 0.21 and a syncular-client over rusqlite 0.43 move together:
that `libsqlite3-sys` asks for SQLCipher 4.20 or later by itself. Delete this directory, its
`[patch.crates-io]` line and the pin check, and run `cargo update -p libsqlite3-sys`.
