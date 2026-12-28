---
id: D-118
title: "keeper's local data may be closed at rest with the owner's key"
date: "2026-12-26"
status: deferred
story: "encryption-at-rest E01 S1"
amends: ["D-21", "D-39", "D-43", "D-70"]
---

# D-118: keeper's local data may be closed at rest with the owner's key

keeper may close its local databases, small state files and working folders on a device under one
per-installation root key `K` controlled by the owner, while leaving unprotected installations byte
for byte unchanged by default.

- **Why.** Full-disk encryption protects a powered-off machine, not copies, backups, or a device
  left unlocked after the owner steps away. Closing keeper's own stores lets a device lock its
  windows after short inactivity and wipe `K` and unmount its closed folder after a long limit,
  logout, or cut-off, without depending on a network connection to unlock again. What is **not**
  promised is tamper-proof storage, hidden file names or sizes, or defence against another program
  running as the same user while the installation is open.
- **Replaces keeper's AD-22 (one SQLite engine, keyed by one layer).** SQLCipher 4.21 over SQLite
  3.54.1 replaces plain SQLite through the vendored `tools/libsqlite3-sys` 0.39.1 copy (amending
  **D-39**; exact diff, SHA-256 and removal rule in `tools/libsqlite3-sys/VENDORED.md`, guarded by
  `bun run check:sqlcipher-pin`). `PRAGMA cipher_compatibility = 4` is pinned. One process-wide
  SQLite auto-extension and VFS shim in `keeper-keyed` keys every connection below the data
  directory, including third-party crates, refuses locked or 0-byte existing databases before a file
  is created, forbids `ATTACH` and `VACUUM INTO`, and keeps SQLite temporary files in memory. When
  protection is off, databases stay plain and byte-compatible with today's keeper.
- **Small state files, closed folder and store manifest.** Every store below the data directory is
  classified in `STORES` (`database`, `sealed`, `folder` or `plain`). Small state files pass
  through the `keeper-ports` sealed-file port (`.kseal` with XChaCha20-Poly1305 and a three-state
  read so closed or damaged files are never treated as absent or overwritten; `keeper-cli`,
  `keeper-nse` and external consumers link no vault code). On Linux desktop, a dedicated unit
  (`keeper-key`, a store-free mode of `keeperd`) holds `K` in memory on a `CLOCK_BOOTTIME` deadline
  and manages one closed `gocryptfs` (2.7.0 or newer) folder paired with the data directory.
  Processes holding keys disable core dumps (`PR_SET_DUMPABLE = 0`, `RLIMIT_CORE = 0`).
- **Amends D-21 (search indexes).** A search index remains derived and disposable when damaged or
  outdated while the installation is open, but **never** when a key is refused or `SQLITE_AUTH` is
  returned. Search `VACUUM` never spills a plain temporary file to disk.
- **Amends D-43 (local sockets).** Beside keeper's main local socket, Linux installations may open
  one private Unix domain socket (`wire/key.sock`) bound through `keeper-wire` for `keeper-key` to
  speak only to the main process of `keeperd`. It carries no module API operations.
- **Exception to D-70 (device encryption policy).** A device's local encryption policy is
  authoritative on that device. A synced wish node may tighten limits immediately, while any
  loosening waits for the device's own unlocked window and fresh confirmation with the owner's
  password entry (`P`) or paper recovery key (`R`) showing the exact change on screen.
- **Audited `unsafe` inventory (`docs/constraints-and-limitations.md`, `AGENTS.md`).**
  `keeper-vault` holds the key derivation, envelope, latch, policy, grant, pair and sealed-file
  format in safe Rust with **zero** `unsafe` code. Because SQLite invokes extensions and VFS
  callbacks only across C FFI, `keeper-keyed` is the one crate permitted to hold the hook and VFS
  shim's twelve audited function-level `#[allow(unsafe_code)]` allowances (`K01`–`K12`, plus two
  test-only allowances in `shim.rs`), recorded in `docs/constraints-and-limitations.md` and
  `AGENTS.md`.
- **Other standing decisions noted.** `D-44` (plain drive folders on phones) will be amended by the
  mobile storage design before protection is enabled on phones or tablets. Under `D-102`, a fully
  locked background service cannot renew its sign-in until the owner unlocks again; unsent work
  remains queued safely.
- **Status / owner:** decided with the owner's encryption-at-rest architecture rulings (2026-12-25);
  every piece lands switched off by default until per-device rollout is approved by the owner.
- **Deferred (the owner, 2026-12-27).** The devices keeper runs on encrypt their own storage and lock
  their own screens, so keeper adds neither a lock nor an encryption of its own for now. What is
  merged **sleeps**: `keeper-vault`, `keeper-sealed`, `keeper-key` with its unit, the unlock window,
  `keeper-migrate` and the hook of `keeper-keyed`. No setting switches it on, no process of it runs,
  no file of it is made, and databases stay plain. Leave it off and as it is: do not build on it, do
  not remove it piece by piece, and ask the owner before either. **At work for everybody** and no part
  of the sleep: SQLite is SQLCipher's build without a key (its vendored copy still has to be kept up
  to date, `tools/libsqlite3-sys/VENDORED.md`), a new store is still named in `STORES`, a search
  leaves no plain temporary file, and unsaved text is kept (`unsaved-files/`).
