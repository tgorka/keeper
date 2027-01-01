# syncular-client — keeper's vendored copy

This directory is `syncular-client` **0.97.0**, the Rust client of the Syncular
sync engine, exactly as crates.io serves it, plus five changes. keeper uses it
through `[patch.crates-io]` in `src-tauri/Cargo.toml` (story 115.6).

- upstream: <https://github.com/syncular/syncular> (`rust/crates/client`)
- copied from: the crates.io package `syncular-client-0.97.0.crate`,
  sha256 `1329fe09caed1fc82f22b3a0d808a5de4ed4c3e0f6a783bec1fa0b9503a14621`
- licence: Apache-2.0 (the package's `license` field; the package ships no
  LICENSE or NOTICE file); its text is the repository's root `LICENSE`

## The first change

```diff
--- syncular-client-0.97.0/src/client.rs
+++ tools/syncular-client/src/client.rs
@@ -716,7 +716,7 @@
             .iter()
             .find(|column| column.name == name)
             .ok_or(())?;
-        Ok((quote_ident(name), column.ty == ColumnType::Integer))
+        Ok::<_, ()>((quote_ident(name), column.ty == ColumnType::Integer))
     };
```

Why: the `column` closure applies `?` to two `Result<_, ()>` values and never
names its own error type, so rustc infers `E` from `E: From<()>`. The crate on
its own has one candidate and compiles. keeper's dependency graph adds
`aws-lc-rs` (through rustls under reqwest 0.13), whose `KeyRejected` and
`Unspecified` implement `From<()>` beside `serde_json::Value`, and the crate
then fails with E0282/E0283 at that line. The annotation states what the code
already means.

## The second change: bootstrap images stay in memory unconditionally (D-118)

In `src/client.rs`, each part marked `keeper:`; in `Cargo.toml`, rusqlite's feature `serialize`.

- `diagnostics_storage` reads `PRAGMA page_size` also as text, as SQLCipher answers it for a closed
  database. Without that the whole report was "unreadable" there, and keeper could not say how much
  room its cached files take.
- `apply_sqlite_segment` unconditionally reads the already-in-memory segment bytes through
  `image_in_memory` (`sqlite3_deserialize`) instead of staging a `.syncular-image-*.tmp` file on
  disk. Keeping it unconditional eliminates any fail-open path if `PRAGMA cipher_status` errors or
  SQLCipher returns `'0'` in a codec error state, and avoids writing plaintext copies to free disk
  space for plain replicas too.

Why: a server's image is a plain SQLite database with a person's rows, already held in memory as
`&[u8]`. Upstream writes it to disk and removes it, which leaves its bytes in the free space of a
disk that is not encrypted.

Test: `keeperd/tests/closed_stores/image.rs`, which proves a read-only directory blocks file
creation while both closed and plain replicas apply bootstrap images cleanly in memory.

## The third change: a replica that does not open is not changed by the try

In `src/client.rs`, each part marked `keeper:`.

- `open_replica` refuses a database file that is empty or missing while its `-wal` is not. SQLite
  takes such a file for a new database and deletes the `-wal`, with every commit that is only there.
- `open_path_with_identity_journal` sets `SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE` until startup succeeded.
  Otherwise the refused connection, as the last one to close, writes the `-wal` into the damaged
  database and deletes it.

Why: after a power cut the `-wal` may hold a person's last unsent writes. Upstream's own contract
says that a refused open leaves the replica as it was (§7.4.2).

Test: `keeper-replica/tests/integration/damaged.rs`.

## The fourth change: one answer that takes everything away is asked about again

In `src/client.rs`, each part marked `keeper:`.

- `process_response` applies nothing of an answer that withdraws every unit served here, two or more, and
  does nothing else. The round fails with `client.withdrawal_doubted`, and the host asks again with its own wait.
- It is believed when it has come five times over ten minutes with no other answer in between (`Said`). Only time in
  which it was asked again counts: a pause of more than five minutes and a clock set anew add nothing. The count is in
  the replica's file (`keeperWithdrawn` in `_syncular_meta`).
- One unit of several is withdrawn at once, as upstream does. So is the only one of a replica, unless something waits
  to be sent, the same answer refused a commit unread, or the one before was in doubt.
- While such an answer is in doubt no commit is sent.
- A commit refused with "scope resolution failed" keeps its place in the outbox and goes out again under a new id on
  the wire, its own followed by `~1`, `~2` and so on, until that refusal is believed by the same measure
  (`keeperSentAnew`). The server stores a refusal under the commit's id and would repeat it for good. A refused commit
  was refused whole, so it cannot be applied twice. Who looks a commit up in the server's tables finds these ids.
- As long as a commit waits that was in a request without an answer, no later one is sent (`keeperAsked`), so a write
  that has to go out anew does not pass a later one of the same row. A replica opened without that note takes all that
  waits for asked. Where the note cannot be written (a full disk), nothing is sent until it can.
- After an answer that only refused commits unread, the ones held back do not make another round at once.

Why: a server answers the same when it could not read what a client may see (`resolveOnce` in `@syncular/server`,
SPEC §3.2 rule 5), and one that has taken somebody out of its directory says it too. Upstream deletes the rows at the
first word, takes every unsent change out of the queue, and never asks again.

Cost: five small reads in each round, and two small writes for each request that sends commits.

Test: `keeper-replica/tests/integration/withdrawn.rs`.

## The fifth change: the replica knows that it is behind

In `src/client.rs` and `src/native_transport.rs`, each part marked `keeper:`.

- An answer of a pull that moves rows writes the marker `keeperArrears` into `_syncular_meta`, in the
  transaction of its first rows. `has_arrears` reads it, also after a restart; `note_arrears` and
  `clear_arrears` are the host's. A schema change at open on a previously synced copy, a doubted
  total withdrawal (`client.withdrawal_doubted`), and a schema-floor stop from either a pull or a
  live delta write it too.
- `set_before_rows` names what is called before rows of a pull or live delta are written. A live
  delta marks `keeperArrears` inside its coalesced transaction so a split across row batches never
  commits partial rows unmarked, clears it in the final commit when clean, and keeps it committed
  atomically with any applied rows on drop or error (rolling back only if writing the marker itself
  fails). A live delta with a commit past its own `LiveEnd` counts as dropped, and `deltas_taken`
  counts those that were taken in whole or held nothing new, and had no unknown frame.
- `HostTransport::set_on_frame` shows inbound frames to the host before they can be drained, and the
  host notes any frame that it does not apply.
- `is_catching_up` says whether a unit has rows still to come.

Why: rows of one server commit can be readable here before those of the next, and upstream tells of
that only while it runs, by its report at the end. keeper has to know at any moment, and after a
restart, whether what it holds is all that the server had.

Test: `keeper-replica/tests/integration/behind.rs`.
## Removal

Delete this directory and its `[patch.crates-io]` entry, then run
`cargo update -p syncular-client`, as soon as a Syncular release names the
closure's error type (or otherwise compiles in keeper's graph), lets a host keep the image
off the disk, leaves a replica it refused to open as it was, tells a failed read from a withdrawal
and tells that more is to come.
