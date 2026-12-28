# matrix-sdk-ui — keeper's vendored copy

This directory is `matrix-sdk-ui` **0.20.1**, the room list, timeline and sync
service of matrix-rust-sdk, exactly as crates.io serves it, with one addition.
keeper uses it through `[patch.crates-io]` in `src-tauri/Cargo.toml` (D-39,
Companion E05 S6).

- upstream: <https://github.com/matrix-org/matrix-rust-sdk> (`crates/matrix-sdk-ui`)
- copied from: the crates.io package `matrix-sdk-ui-0.20.1.crate`,
  sha256 `d966437257210a1816d389be52f7a4e3b3f4ba313813710f230d8a2413880ac5`
- licence: Apache-2.0 (the package's `license` field; the package ships no
  LICENSE or NOTICE file); its text is the repository's root `LICENSE`
- left out: `tests/` with its `[[test]]` entry in `Cargo.toml`,
  `proptest-regressions/`, `changelog.d/` and `Cargo.lock`, which nothing here
  builds or reads

## The change

In `src/room_list_service/mod.rs`:

```diff
@@ -107,6 +107,22 @@
     (StateEventType::RoomImagePack, "*"),
 ];
 
+/// keeper: the state a bridge leaves in a room it made (MSC2346, and the type
+/// before it), asked for every room. See `VENDORED.md`.
+const BRIDGE_REQUIRED_STATE: &[&str] = &["m.bridge", "uk.half-shot.bridge"];
+
+/// keeper: [`DEFAULT_REQUIRED_STATE`] and [`BRIDGE_REQUIRED_STATE`].
+fn required_state() -> impl Iterator<Item = (StateEventType, String)> {
+    DEFAULT_REQUIRED_STATE
+        .iter()
+        .map(|(state_event, value)| (state_event.clone(), (*value).to_owned()))
+        .chain(
+            BRIDGE_REQUIRED_STATE
+                .iter()
+                .map(|state_event| (StateEventType::from(*state_event), "*".to_owned())),
+        )
+}
+
 /// The default `required_state` constant value for sliding sync room
 /// subscriptions that must be added to `DEFAULT_REQUIRED_STATE`.
 const DEFAULT_ROOM_SUBSCRIPTION_EXTRA_REQUIRED_STATE: &[(StateEventType, &str)] =
@@ -235,12 +251,7 @@
                             .add_range(ALL_ROOMS_DEFAULT_SELECTIVE_RANGE),
                     )
                     .timeline_limit(timeline_limit)
-                    .required_state(
-                        DEFAULT_REQUIRED_STATE
-                            .iter()
-                            .map(|(state_event, value)| (state_event.clone(), (*value).to_owned()))
-                            .collect(),
-                    )
+                    .required_state(required_state().collect())
                     .filters(Some(assign!(http::request::ListFilters::default(), {
                         // As defined in the [SlidingSync MSC] If unset, both
                         // invited and joined rooms are returned. If false, no
@@ -561,9 +572,7 @@
 
 fn room_subscription_settings() -> http::request::RoomSubscription {
     assign!(http::request::RoomSubscription::default(), {
-        required_state: DEFAULT_REQUIRED_STATE.iter().map(|(state_event, value)| {
-            (state_event.clone(), (*value).to_owned())
-        })
+        required_state: required_state()
         .chain(
             DEFAULT_ROOM_SUBSCRIPTION_EXTRA_REQUIRED_STATE.iter().map(|(state_event, value)| {
                 (state_event.clone(), (*value).to_owned())
```

Why: keeper names the network of a bridged room, and finds a person through a
bridge's stand-in, by the state the bridge leaves in the room. A sliding sync
brings only the state it was asked for, upstream asks for a fixed list, and no
builder of `RoomListService` or `SyncService` adds to it. Asking the server for
that state of one room when somebody is looked up would tell it who is.

What a server has sent over a connection it does not send again, so keeper names
the connection anew whenever this list grows (`ROOM_LIST_CONNECTION` in
`keeper-core/src/account.rs`).

## At the next raise of matrix-sdk

Look whether it holds matrix-org/matrix-rust-sdk#7418, and if so take `#[ignore]`
off `a_late_answer_leaves_the_newer_message_last` in `keeper-matrix`.

## Removal

Delete this directory and its `[patch.crates-io]` entry, then run
`cargo update -p matrix-sdk-ui`, as soon as a matrix-sdk-ui release lets the
required state of the room list be added to.
