# wry — keeper's vendored copy

This directory is `wry` **0.55.1**, the layer under Tauri that shows keeper's page,
exactly as crates.io serves it, with one changed line. keeper uses it through
`[patch.crates-io]` in `src-tauri/Cargo.toml` (D-39, Keeperbook story 4.2).

- upstream: <https://github.com/tauri-apps/wry>
- copied from: the crates.io package `wry-0.55.1.crate`,
  sha256 `186f9871daa55fd9c016578b810d149de58367113db7fb72b462d2323ce19514`
- licence: Apache-2.0 OR MIT (`LICENSE-APACHE`, `LICENSE-MIT`, unchanged)
- left out: `examples/` with its `[[example]]` entries in `Cargo.toml`, `Cargo.lock`,
  `MOBILE.md`, `SECURITY.md`, `renovate.json`, `rustfmt.toml`, `.cargo/`, `.gitignore`
  and `.license_template`, which nothing here builds or reads

## The change

In `src/android/main_pipe.rs`:

```diff
@@ -24,7 +24,7 @@
 static CHANNEL: Lazy<(
   Sender<(ActivityId, WebViewMessage)>,
   Receiver<(ActivityId, WebViewMessage)>,
-)> = Lazy::new(|| bounded(8));
+)> = Lazy::new(unbounded); // keeper: was `bounded(8)`, see VENDORED.md
 pub static MAIN_PIPE: Lazy<[OwnedFd; 2]> = Lazy::new(|| {
   let mut pipe: [RawFd; 2] = Default::default();
   unsafe { libc::pipe(pipe.as_mut_ptr()) };
```

## Why

The queue carries every wish to Android's main thread: a script for the page, a
plugin's call. Only the main thread takes from it. When Android makes keeper's window
again (`onCreate` after a changed font size, a new wallpaper's colours, or any change
the manifest does not name), the main thread puts a wish of its own in there
(`android_setup`: make the page). With 8 waiting it waited for room that nobody else can
make, and keeper stood still for good: 4 of 10 times when the window was made again
about a second after the start, on an emulated tablet with Android 17. The stack was
`crossbeam_channel::…::send` under `wry::android::android_setup`.

Without a bound nobody waits. What was put in is taken out in its order, as before.

## When it can go

When a wry that `tauri-runtime-wry` asks for has no bounded queue there, or no longer sends
from the main thread to itself. On 2026-12-26 upstream has neither: 0.57.0 and the
development branch still say `bounded(8)`, and we found no issue that names it.

**Beware of a bump:** the patch is for 0.55.1. When Tauri asks for a version it does not
satisfy, Cargo builds the published crate and says only in a warning that the patch was
not used. The device test `anActivityPutBackDoesNotReopenTheShelf`
(`scripts/test-android.sh`) freezes then.
