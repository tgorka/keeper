//! The I/O matrix of E01 story 2 against a real `a2ui.db`: reopen,
//! persistence failure, compaction, the `/state` boundary, the catalog,
//! ids and segments, owner tokens and their secrecy, dismissal, action
//! replay, eviction, `state_watch` and the `a2ui.apply` span.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use keeper_a2ui_api::op::{
    ActionEmitInput, ActionPollInput, StateGetInput, StatePatch, StatePatchInput, StateWatchInput,
    SurfaceInput, SurfaceUpsertInput,
};
use keeper_a2ui_api::{
    reason, A2uiBatchVm, A2uiMessage, CHROME_SOURCE, CODEC_HEADER, DISMISSED_EVENT, LIMITS,
};
use loro::LoroDoc;
use rusqlite::Connection;
use serde_json::{json, Value};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::Layer;

use super::{graph_upsert, object, open, upsert, ManualClock, FINDER_SLOT, HARBOR_WALK, T0};
use crate::store::Imported;
use crate::{A2uiError, Caller, Code, Store, Watch, WATCH_CAPACITY};

fn db(dir: &Path) -> Connection {
    Connection::open(dir.join("a2ui/a2ui.db")).expect("a2ui.db")
}

fn patch(surface_id: &str, token: Option<&str>, patches: &[(&str, Value)]) -> StatePatchInput {
    StatePatchInput {
        surface_id: surface_id.to_owned(),
        owner_token: token.map(str::to_owned),
        patches: patches
            .iter()
            .map(|(path, value)| StatePatch {
                path: (*path).to_owned(),
                value: value.clone(),
            })
            .collect(),
    }
}

fn get(surface_id: &str, token: Option<&str>) -> StateGetInput {
    StateGetInput {
        surface_id: surface_id.to_owned(),
        owner_token: token.map(str::to_owned),
        path: None,
    }
}

fn surface(surface_id: &str, token: Option<&str>) -> SurfaceInput {
    SurfaceInput {
        surface_id: surface_id.to_owned(),
        owner_token: token.map(str::to_owned),
    }
}

fn poll(surface_id: &str, token: Option<&str>) -> ActionPollInput {
    ActionPollInput {
        surface_id: surface_id.to_owned(),
        owner_token: token.map(str::to_owned),
        cursor: None,
        limit: None,
    }
}

fn emit(surface_id: &str, action_id: &str) -> ActionEmitInput {
    ActionEmitInput {
        surface_id: surface_id.to_owned(),
        action_id: action_id.to_owned(),
        source_component_id: "send".to_owned(),
        event: "send".to_owned(),
        context: object(json!({"name": "Ada"})),
        turn: None,
    }
}

fn state(store: &Store, surface_id: &str) -> Value {
    store
        .state_get(Caller::Person, get(surface_id, None))
        .expect("state_get")
        .value
}

fn reason_of<T: std::fmt::Debug>(outcome: Result<T, A2uiError>) -> Option<&'static str> {
    outcome.expect_err("a refusal").reason()
}

/// Every batch received so far.
fn drain(rx: &mut Watch) -> Vec<A2uiBatchVm> {
    let mut out = Vec::new();
    while let Ok(batch) = rx.try_recv() {
        out.push(batch);
    }
    out
}

fn ulid(n: u32) -> String {
    format!("01J{n:023}")
}

/// Every snapshot and delta blob `a2ui.db` holds.
fn stored_blobs(dir: &Path) -> Vec<Vec<u8>> {
    let conn = db(dir);
    let mut stmt = conn
        .prepare("SELECT bytes FROM snapshot UNION ALL SELECT bytes FROM delta")
        .expect("select");
    stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
}

#[test]
fn the_store_is_send_and_sync() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Store>();
}

/// E01-REQ-16, E01-REQ-18, E01-REQ-19: definitions, `/state`, actions and
/// revisions survive a reopen; the peer id is the database's, unchanged,
/// and every document's; every stored blob starts with the codec header.
#[test]
fn a_reopened_store_returns_everything() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let peer = store.peer();

    let mut person = upsert("orders");
    person.state = Some(object(json!({"title": "Orders", "rows": [1, 2]})));
    store
        .surface_upsert(Caller::Person, person)
        .expect("create");
    store
        .state_patch(
            Caller::Person,
            patch(
                "orders",
                None,
                &[("/state/rows/-", json!(3)), ("/state/n", json!({"x": 1}))],
            ),
        )
        .expect("patch");
    store.action_emit(emit("orders", &ulid(1))).expect("emit");
    clock.advance(5);
    store.action_emit(emit("orders", &ulid(2))).expect("emit");

    let agent = store
        .surface_upsert(Caller::Agent, upsert("agent_board"))
        .expect("agent create");
    let token = agent.owner_token.expect("a token");
    store
        .state_patch(
            Caller::Agent,
            patch(
                "agent_board",
                Some(&token),
                &[("/state/title", json!("Hi"))],
            ),
        )
        .expect("agent patch");
    store
        .surface_upsert(Caller::Person, upsert("gone"))
        .expect("create");
    store
        .surface_delete(Caller::Person, surface("gone", None))
        .expect("dismiss");

    let before: BTreeMap<&str, _> = ["orders", "agent_board"]
        .into_iter()
        .map(|id| {
            (
                id,
                store
                    .state_snapshot(Caller::Person, surface(id, None))
                    .expect("snapshot"),
            )
        })
        .collect();
    let actions = store
        .action_poll(Caller::Person, poll("orders", None))
        .expect("poll");
    let dismissal = store
        .action_poll(Caller::Person, poll("gone", None))
        .expect("poll");
    drop(store);

    let store = open(dir.path(), &clock);
    assert_eq!(store.peer(), peer, "the peer id is the database's");
    for id in ["orders", "agent_board", "gone"] {
        assert_eq!(store.doc_peer(id), Some(peer.0), "{id}'s document");
    }
    for (id, snapshot) in before {
        assert_eq!(
            store
                .state_snapshot(Caller::Person, surface(id, None))
                .expect("snapshot"),
            snapshot
        );
    }
    assert_eq!(
        state(&store, "orders"),
        json!({"title": "Orders", "rows": [1, 2, 3], "n": {"x": 1}})
    );
    assert_eq!(
        store
            .action_poll(Caller::Person, poll("orders", None))
            .expect("poll"),
        actions
    );
    assert_eq!(actions.actions.len(), 2);
    assert_eq!(
        store
            .action_poll(Caller::Agent, poll("agent_board", Some(&token)))
            .expect("the token still reaches")
            .actions
            .len(),
        0
    );
    assert_eq!(
        store
            .action_poll(Caller::Person, poll("gone", None))
            .expect("poll"),
        dismissal
    );
    assert_eq!(
        reason_of(store.state_get(Caller::Person, get("gone", None))),
        Some(reason::UNKNOWN_SURFACE)
    );
    let revision = store
        .state_patch(
            Caller::Person,
            patch("orders", None, &[("/state/title", json!("x"))]),
        )
        .expect("patch after reopen")
        .revision;
    assert_eq!(revision, 3);

    let blobs = stored_blobs(dir.path());
    assert!(blobs.len() >= 4);
    assert!(blobs.iter().all(|blob| blob.starts_with(CODEC_HEADER)));
}

/// E01-REQ-20: a commit the database refuses answers `INTERNAL`, emits
/// nothing and changes nothing; the next one succeeds.
#[test]
fn a_failed_persist_changes_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let mut input = upsert("orders");
    input.state = Some(object(json!({"title": "Orders"})));
    store.surface_upsert(Caller::Person, input).expect("create");
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    assert_eq!(drain(&mut rx).len(), 1);

    let injector = db(dir.path());
    injector
        .execute_batch(
            "CREATE TRIGGER fail_delta BEFORE INSERT ON delta BEGIN SELECT RAISE(ABORT, 'injected'); END;
             CREATE TRIGGER fail_snapshot BEFORE INSERT ON snapshot BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .expect("triggers");
    let error = store
        .state_patch(
            Caller::Person,
            patch("orders", None, &[("/state/title", json!("New"))]),
        )
        .expect_err("the commit fails");
    assert_eq!(error.code(), Code::Internal);
    assert_eq!(error.reason(), None);
    assert!(drain(&mut rx).is_empty(), "no batch");
    let after = store
        .state_get(Caller::Person, get("orders", None))
        .expect("get");
    assert_eq!(after.value, json!({"title": "Orders"}));
    assert_eq!(after.revision, 1);

    let ghost = store.surface_upsert(Caller::Person, upsert("ghost"));
    assert_eq!(ghost.expect_err("fails").code(), Code::Internal);
    assert_eq!(
        reason_of(store.state_get(Caller::Person, get("ghost", None))),
        Some(reason::UNKNOWN_SURFACE),
        "no ghost surface"
    );

    injector
        .execute_batch("DROP TRIGGER fail_delta; DROP TRIGGER fail_snapshot;")
        .expect("drop");
    let ok = store
        .state_patch(
            Caller::Person,
            patch("orders", None, &[("/state/title", json!("New"))]),
        )
        .expect("the next patch succeeds");
    assert_eq!(ok.revision, 2);
    let batches = drain(&mut rx);
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].revision, 2);
    drop(store);
    let store = open(dir.path(), &ManualClock::at(T0));
    assert_eq!(state(&store, "orders"), json!({"title": "New"}));
}

/// E01-REQ-21: past `a2uiCompactAfterDeltas` the state is one snapshot and
/// at most the bound of deltas, and reads the same after a reopen.
#[test]
fn compaction_keeps_one_snapshot_and_the_value() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    let patches = LIMITS.compact_after_deltas + 1;
    let mut expected = Value::Null;
    for i in 0..patches {
        let key = format!("k{}", i % 7);
        if i + 1 == patches {
            // The value before the patch that compacts, plus its effect.
            expected = state(&store, "orders");
            expected[&key] = json!(i);
        }
        store
            .state_patch(
                Caller::Person,
                patch("orders", None, &[(&format!("/state/{key}"), json!(i))]),
            )
            .expect("patch");
    }
    let value = state(&store, "orders");
    assert_eq!(value, expected, "compaction keeps the value");
    let conn = db(dir.path());
    let count = |sql: &str| -> u64 {
        u64::try_from(
            conn.query_row(sql, [], |r| r.get::<_, i64>(0))
                .expect("count"),
        )
        .expect("n")
    };
    assert_eq!(
        count("SELECT COUNT(*) FROM snapshot WHERE surface_id = 'orders'"),
        1
    );
    let held = count("SELECT COUNT(*) FROM delta WHERE surface_id = 'orders'");
    assert!(held <= LIMITS.compact_after_deltas, "{held} deltas held");
    assert!(held < patches);
    drop(store);
    let store = open(dir.path(), &clock);
    assert_eq!(state(&store, "orders"), expected);
    assert!(stored_blobs(dir.path())
        .iter()
        .all(|b| b.starts_with(CODEC_HEADER)));
}

/// E01-REQ-22, E01-REQ-28: no write and no import lands outside `/state`.
#[test]
fn nothing_lands_outside_state() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let mut input = upsert("orders");
    input.state = Some(object(json!({"n": 1, "l": [1]})));
    store.surface_upsert(Caller::Person, input).expect("create");
    for (path, value, expected) in [
        ("/draft/x", json!(1), reason::OUTSIDE_STATE),
        ("", json!({}), reason::OUTSIDE_STATE),
        ("/other", json!(1), reason::OUTSIDE_STATE),
        ("/state", json!(3), reason::PATH),
        ("/state//x", json!(1), reason::PATH),
        ("/state/a~9", json!(1), reason::PATH),
        ("/state/n/x", json!(1), reason::PATH),
        ("/state/l/7", json!(1), reason::PATH),
    ] {
        assert_eq!(
            reason_of(store.state_patch(
                Caller::Person,
                patch("orders", None, &[("/state/ok", json!(true)), (path, value)])
            )),
            Some(expected),
            "{path}"
        );
    }
    assert_eq!(state(&store, "orders"), json!({"n": 1, "l": [1]}));

    let outsider = LoroDoc::new();
    outsider.get_map("draft").insert("x", 1).expect("insert");
    outsider.get_map("state").insert("y", 2).expect("insert");
    let mut blob = CODEC_HEADER.to_vec();
    blob.extend(outsider.export(loro::ExportMode::Snapshot).expect("export"));
    assert_eq!(
        reason_of(store.import_state("orders", &blob)),
        Some(reason::OUTSIDE_STATE)
    );
    assert_eq!(state(&store, "orders"), json!({"n": 1, "l": [1]}));
    assert_eq!(
        store
            .state_get(Caller::Person, get("orders", None))
            .expect("get")
            .revision,
        1
    );
    // E01.2 defer (B): bytes the codec cannot read are the sender's fault,
    // and a blob past the bound is refused before it is decoded.
    for garbage in [
        &b"no header"[..],
        &[CODEC_HEADER, b"\x00\x01garbage"].concat(),
    ] {
        let error = store.import_state("orders", garbage).expect_err("garbage");
        assert_eq!(error.code(), Code::InvalidArgument);
        assert_eq!(error.reason(), Some(reason::CODEC));
    }
    let huge = vec![0_u8; usize::try_from(LIMITS.blob_max_bytes).expect("n") + 1];
    let error = store.import_state("orders", &huge).expect_err("huge");
    assert_eq!(error.code(), Code::ResourceExhausted);
    assert_eq!(error.reason(), Some(reason::BLOB_BYTES));
    assert_eq!(state(&store, "orders"), json!({"n": 1, "l": [1]}));
    assert_eq!(
        reason_of(store.state_get(
            Caller::Person,
            StateGetInput {
                path: Some("/draft/x".to_owned()),
                ..get("orders", None)
            }
        )),
        Some(reason::OUTSIDE_STATE)
    );
}

fn with_component(component: Value) -> SurfaceUpsertInput {
    let mut input = upsert("orders");
    input.components = vec![
        object(json!({"id": "root", "component": "Column", "children": ["c"]})),
        object(component),
    ];
    input
}

/// E01-REQ-23, E01-REQ-24, E01-REQ-25, E01-REQ-26, INV-1, INV-6: each
/// refusal with its reason, nothing created.
#[test]
fn definitions_are_refused_with_their_reasons() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let field = |path: &str| json!({"id": "c", "component": "TextField", "label": "N", "value": {"@path": path}});
    let mut cases = vec![
        (
            with_component(field("/state/name")),
            reason::INPUT_UNDER_STATE,
        ),
        (with_component(field("name")), reason::INPUT_UNDER_STATE),
        (
            with_component(field("/elsewhere/name")),
            reason::INPUT_UNDER_STATE,
        ),
        (
            with_component(json!({"id": "c", "component": "Image", "url": "x"})),
            reason::NOT_IN_CATALOG,
        ),
        (
            with_component(json!({"id": "c", "component": "Tabs", "tabs": []})),
            reason::NOT_IN_CATALOG,
        ),
        (
            with_component(json!({"id": "c", "component": "Button", "label": "Go",
                "action": {"functionCall": {"@call": "openUrl", "args": {"url": "x"}}}})),
            reason::NOT_IN_CATALOG,
        ),
        (
            with_component(json!({"id": "c", "component": "Text", "text": "x", "onClick": "y"})),
            reason::NOT_IN_CATALOG,
        ),
        (
            with_component(
                json!({"id": "c", "component": "Text", "text": "x", "@catalogId": "keeper:a2ui/v2"}),
            ),
            reason::NOT_IN_CATALOG,
        ),
        (
            with_component(json!({"id": "order-title", "component": "Text", "text": "x"})),
            reason::COMPONENT_ID,
        ),
        (
            with_component(
                json!({"id": "c", "component": "Text", "text": {"@path": "/state/constructor/x"}}),
            ),
            reason::FORBIDDEN_SEGMENT,
        ),
        (
            with_component(
                json!({"id": "c", "component": "Text", "text": "x", "@metadata": {"__proto__": 1}}),
            ),
            reason::FORBIDDEN_SEGMENT,
        ),
        (
            with_component(
                json!({"id": "c", "component": "Text", "text": "x", "@accessibility": {"label": "Approve"}}),
            ),
            reason::ACCESSIBILITY_LABEL,
        ),
        (
            with_component(
                json!({"id": "c", "component": "Text", "text": "x", "@accessibility": {"label": {"@path": "/state/l"}}}),
            ),
            reason::ACCESSIBILITY_LABEL,
        ),
        (
            with_component(
                json!({"id": "c", "component": "Text", "text": "x", "accessibility": {"label": "Approve"}}),
            ),
            reason::ACCESSIBILITY_LABEL,
        ),
        (
            with_component(
                json!({"id": "c", "component": "Text", "text": "x", "accessibility": {}}),
            ),
            reason::NOT_IN_CATALOG,
        ),
    ];
    let mut other_catalog = upsert("orders");
    other_catalog.catalog_id = "https://a2ui.org/basic_catalog.json".to_owned();
    cases.push((other_catalog, reason::NOT_IN_CATALOG));
    let mut send = upsert("orders");
    send.send_data_model = Some(true);
    cases.push((send, reason::SEND_DATA_MODEL));
    let mut bad_id = upsert("../../etc");
    bad_id.state = None;
    cases.push((bad_id, reason::SURFACE_ID));
    cases.push((upsert("a-b"), reason::SURFACE_ID));
    for key in ["__proto__", "constructor", "prototype"] {
        let mut polluted = upsert("orders");
        polluted.state = Some(object(json!({"ok": {key: 1}})));
        cases.push((polluted, reason::FORBIDDEN_SEGMENT));
    }
    let mut no_root = upsert("orders");
    no_root.components.remove(0);
    cases.push((no_root, reason::DEFINITION));
    for (input, expected) in cases {
        let shown = serde_json::to_string(&input).expect("json");
        assert_eq!(
            reason_of(store.surface_upsert(Caller::Person, input)),
            Some(expected),
            "{shown}"
        );
    }
    assert_eq!(
        reason_of(store.state_get(Caller::Person, get("orders", None))),
        Some(reason::UNKNOWN_SURFACE)
    );
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    for segment in ["__proto__", "constructor", "prototype"] {
        assert_eq!(
            reason_of(store.state_patch(
                Caller::Person,
                patch(
                    "orders",
                    None,
                    &[(&format!("/state/a/{segment}"), json!(1))]
                )
            )),
            Some(reason::FORBIDDEN_SEGMENT)
        );
    }
}

/// INV-6: arbitrary JSON in a definition, a state or a patch is refused or
/// accepted, never a panic.
#[test]
fn no_input_panics() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    let mut seed = 0x5EED_u64;
    let mut next = move || {
        seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    const WORDS: &[&str] = &[
        "id",
        "component",
        "root",
        "Text",
        "text",
        "children",
        "@path",
        "@call",
        "/state/x",
        "/draft/x",
        "__proto__",
        "label",
        "@accessibility",
        "value",
        "TextField",
        "List",
        "path",
        "componentId",
        "required",
        "args",
        "",
        "~",
        "/",
        "Column",
    ];
    fn random(next: &mut impl FnMut() -> u64, depth: u32) -> Value {
        let word = |n: u64| WORDS[usize::try_from(n % WORDS.len() as u64).unwrap_or(0)];
        match next() % if depth > 3 { 4 } else { 6 } {
            0 => Value::Null,
            1 => json!(next().is_multiple_of(3)),
            2 => json!(next() % 1000),
            3 => json!(word(next())),
            4 => Value::Array((0..next() % 4).map(|_| random(next, depth + 1)).collect()),
            _ => Value::Object(
                (0..next() % 5)
                    .map(|_| (word(next()).to_owned(), random(next, depth + 1)))
                    .collect(),
            ),
        }
    }
    for _ in 0..500 {
        let mut input = upsert("orders");
        let component = random(&mut next, 0);
        if let Value::Object(map) = component {
            input.components.push(map);
        }
        if let Value::Object(map) = random(&mut next, 1) {
            input.state = Some(map);
        }
        let _ = store.surface_upsert(Caller::Person, input);
        let pointer = format!(
            "/state/{}",
            WORDS[usize::try_from(next() % WORDS.len() as u64).unwrap_or(0)]
        );
        let _ = store.state_patch(
            Caller::Person,
            patch("orders", None, &[(&pointer, random(&mut next, 0))]),
        );
    }
    assert!(store.state_get(Caller::Person, get("orders", None)).is_ok());
}

/// A span's name and its recorded fields.
type SpanRecord = (String, BTreeMap<String, String>);

/// A layer keeping every span's fields and every event's text.
#[derive(Clone, Default)]
struct Capture {
    open: Arc<Mutex<BTreeMap<u64, SpanRecord>>>,
    spans: Arc<Mutex<Vec<SpanRecord>>>,
    text: Arc<Mutex<String>>,
}

struct Fields<'a>(&'a mut BTreeMap<String, String>);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Capture {
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, _: Context<'_, S>) {
        let mut fields = BTreeMap::new();
        attrs.record(&mut Fields(&mut fields));
        if let Ok(mut open) = self.open.lock() {
            open.insert(id.into_u64(), (attrs.metadata().name().to_owned(), fields));
        }
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, _: Context<'_, S>) {
        if let Ok(mut open) = self.open.lock() {
            if let Some((_, fields)) = open.get_mut(&id.into_u64()) {
                values.record(&mut Fields(fields));
            }
        }
    }

    fn on_close(&self, id: Id, _: Context<'_, S>) {
        let closed = self
            .open
            .lock()
            .ok()
            .and_then(|mut open| open.remove(&id.into_u64()));
        if let (Some(span), Ok(mut spans)) = (closed, self.spans.lock()) {
            spans.push(span);
        }
    }

    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut fields = BTreeMap::new();
        event.record(&mut Fields(&mut fields));
        if let Ok(mut text) = self.text.lock() {
            text.push_str(&format!("{fields:?}\n"));
        }
    }
}

impl Capture {
    fn all_text(&self) -> String {
        let spans = self.spans.lock().expect("spans");
        let mut text = self.text.lock().expect("text").clone();
        for (name, fields) in spans.iter() {
            text.push_str(&format!("{name} {fields:?}\n"));
        }
        text
    }
}

/// E01-REQ-29, E01-REQ-30, E01-REQ-31: an agent's create answers a token
/// once; without it or with a wrong one, every operation answers exactly
/// what an unknown surface does; no file, batch or log line holds it.
#[test]
fn owner_tokens_isolate_and_stay_secret() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());
    let dir = tempfile::tempdir().expect("dir");
    let (token, batches) = tracing::subscriber::with_default(subscriber, || {
        let store = open(dir.path(), &ManualClock::at(T0));
        let mut everything = store
            .watch(Caller::Person, StateWatchInput::default())
            .expect("watch");
        let created = store
            .surface_upsert(Caller::Agent, upsert("board"))
            .expect("create");
        assert!(created.created);
        let token = created.owner_token.expect("a token on create");
        assert_eq!(token.len(), 64);
        let person = store
            .surface_upsert(Caller::Person, upsert("mine"))
            .expect("person create");
        let person_token = person.owner_token.expect("a token on every create");
        assert_ne!(person_token, token);

        let unknown = A2uiError::unknown_surface();
        let refusals = |id: &str, token: Option<&str>| -> Vec<A2uiError> {
            let mut replace = upsert(id);
            replace.owner_token = token.map(str::to_owned);
            let mut refused = vec![
                store
                    .state_get(Caller::Agent, get(id, token))
                    .expect_err("get"),
                store
                    .state_patch(Caller::Agent, patch(id, token, &[("/state/x", json!(1))]))
                    .expect_err("patch"),
                store
                    .state_snapshot(Caller::Agent, surface(id, token))
                    .expect_err("snapshot"),
                store
                    .action_poll(Caller::Agent, poll(id, token))
                    .expect_err("poll"),
                store
                    .watch(
                        Caller::Agent,
                        StateWatchInput {
                            surface_id: Some(id.to_owned()),
                            owner_token: token.map(str::to_owned),
                        },
                    )
                    .expect_err("watch"),
                store
                    .surface_delete(Caller::Agent, surface(id, token))
                    .expect_err("delete"),
            ];
            // An upsert of an unknown id creates it; of a held one, it needs the token.
            if id != "nowhere" {
                refused.push(
                    store
                        .surface_upsert(Caller::Agent, replace)
                        .expect_err("replace"),
                );
            }
            refused
        };
        for error in refusals("board", None)
            .into_iter()
            .chain(refusals("board", Some("not-the-token")))
            .chain(refusals("board", Some(&"0".repeat(64))))
            .chain(refusals("nowhere", Some(&token)))
            .chain(refusals("mine", Some(&token)))
        {
            assert_eq!(error, unknown);
        }
        assert_eq!(
            reason_of(store.watch(Caller::Agent, StateWatchInput::default())),
            Some(reason::SURFACE_ID)
        );

        store
            .state_patch(
                Caller::Agent,
                patch("board", Some(&token), &[("/state/x", json!(1))]),
            )
            .expect("with the token");
        let mut replace = upsert("board");
        replace.owner_token = Some(token.clone());
        let replaced = store
            .surface_upsert(Caller::Agent, replace)
            .expect("replace");
        assert!(!replaced.created);
        assert_eq!(replaced.owner_token, None, "answered once");
        assert_eq!(replaced.definition_rev, 2);
        let mut follow = store
            .watch(
                Caller::Agent,
                StateWatchInput {
                    surface_id: Some("board".to_owned()),
                    owner_token: Some(token.clone()),
                },
            )
            .expect("follow");
        store
            .state_patch(
                Caller::Person,
                patch("mine", None, &[("/state/x", json!(1))]),
            )
            .expect("another surface");
        let followed = drain(&mut follow);
        assert_eq!(followed.len(), 1, "one surface only");
        assert_eq!(followed[0].surface_id, "board");
        store
            .surface_delete(Caller::Agent, surface("board", Some(&token)))
            .expect("delete");
        assert!(matches!(
            follow.try_recv().map(|b| b.messages),
            Ok(messages) if matches!(messages.as_slice(), [A2uiMessage::DeleteSurface { .. }])
        ));
        assert!(
            matches!(
                follow.try_recv(),
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
            ),
            "the follow ends after its deleteSurface"
        );
        (token, drain(&mut everything))
    });

    let needle = token.as_bytes();
    let holds = |haystack: &[u8]| haystack.windows(needle.len()).any(|w| w == needle);
    for file in ["a2ui.db", "a2ui.db-wal", "a2ui.db-shm"] {
        let path = dir.path().join("a2ui").join(file);
        if let Ok(bytes) = std::fs::read(&path) {
            assert!(!holds(&bytes), "{file} holds the token");
        }
    }
    assert!(!batches.is_empty());
    let json = serde_json::to_string(&batches).expect("json");
    assert!(!holds(json.as_bytes()), "a batch holds the token");
    let logs = capture.all_text();
    assert!(logs.contains("a2ui.apply"), "the capture saw the spans");
    assert!(!holds(logs.as_bytes()), "a log line holds the token");
}

/// E01-REQ-32: the person's dismissal deletes the surface for watchers and
/// readers and leaves one `surface_dismissed` action for the token holder.
#[test]
fn a_dismissal_reaches_the_agent_through_the_log() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let mut input = upsert("board");
    input.state = Some(object(json!({"title": "Hi"})));
    let token = store
        .surface_upsert(Caller::Agent, input)
        .expect("create")
        .owner_token
        .expect("token");
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    drain(&mut rx);
    store
        .surface_delete(Caller::Person, surface("board", None))
        .expect("dismiss");
    let batches = drain(&mut rx);
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].revision, 2);
    assert!(matches!(
        batches[0].messages.as_slice(),
        [A2uiMessage::DeleteSurface { .. }]
    ));
    for error in [
        store
            .state_get(Caller::Person, get("board", None))
            .expect_err("get"),
        store
            .state_get(Caller::Agent, get("board", Some(&token)))
            .expect_err("get"),
        store
            .state_snapshot(Caller::Person, surface("board", None))
            .expect_err("snapshot"),
        store
            .state_patch(
                Caller::Agent,
                patch("board", Some(&token), &[("/state/x", json!(1))]),
            )
            .expect_err("patch"),
        store
            .action_emit(emit("board", &ulid(1)))
            .expect_err("emit"),
        store
            .surface_delete(Caller::Person, surface("board", None))
            .expect_err("again"),
    ] {
        assert_eq!(error, A2uiError::unknown_surface());
    }
    let polled = store
        .action_poll(Caller::Agent, poll("board", Some(&token)))
        .expect("the token holder polls");
    assert_eq!(polled.actions.len(), 1);
    let action = &polled.actions[0];
    assert_eq!(action.event, DISMISSED_EVENT);
    assert_eq!(action.source_component_id, CHROME_SOURCE);
    assert!(action.context.is_empty());
    assert_eq!(crate::validate::action_id(&action.action_id), Ok(()));
    let conn = db(dir.path());
    let left: i64 = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM snapshot) + (SELECT COUNT(*) FROM delta) + \
             (SELECT COUNT(*) FROM surface WHERE definition IS NOT NULL)",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(left, 0, "definition and state are gone");

    let mut again = upsert("board");
    again.owner_token = Some(token.clone());
    let redrawn = store.surface_upsert(Caller::Agent, again).expect("redraw");
    assert!(!redrawn.created);
    let batches = drain(&mut rx);
    assert!(matches!(
        batches[0].messages.first(),
        Some(A2uiMessage::CreateSurface { .. })
    ));
    assert_eq!(state(&store, "board"), json!({}));
    store
        .surface_delete(Caller::Agent, surface("board", Some(&token)))
        .expect("the agent deletes");
    assert_eq!(
        store
            .action_poll(Caller::Agent, poll("board", Some(&token)))
            .expect_err("gone"),
        A2uiError::unknown_surface()
    );
}

/// E01-REQ-33, I5: a replayed action answers the first and appends nothing;
/// actions are checked, paged and trimmed.
#[test]
fn actions_replay_page_and_trim() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    let first = store.action_emit(emit("orders", &ulid(1))).expect("emit");
    clock.advance(10);
    let again = store.action_emit(emit("orders", &ulid(1))).expect("replay");
    assert_eq!(first, again);
    assert_eq!(first.at_ms, T0);
    assert_eq!(
        store
            .action_poll(Caller::Person, poll("orders", None))
            .expect("poll")
            .actions
            .len(),
        1
    );

    let mut bad = emit("orders", "not-a-ulid");
    assert_eq!(
        reason_of(store.action_emit(bad.clone())),
        Some(reason::ACTION)
    );
    bad.action_id = ulid(2);
    bad.source_component_id = "nowhere".to_owned();
    assert_eq!(
        reason_of(store.action_emit(bad.clone())),
        Some(reason::ACTION)
    );
    bad.source_component_id = "send".to_owned();
    bad.event = String::new();
    assert_eq!(
        reason_of(store.action_emit(bad.clone())),
        Some(reason::ACTION)
    );
    bad.event = "send".to_owned();
    bad.context = object(json!({"constructor": 1}));
    assert_eq!(
        reason_of(store.action_emit(bad)),
        Some(reason::FORBIDDEN_SEGMENT)
    );

    let total = LIMITS.max_retained_actions + 5;
    for n in 2..=u32::try_from(total).expect("n") {
        store.action_emit(emit("orders", &ulid(n))).expect("emit");
    }
    let mut seen = Vec::new();
    let mut cursor = None;
    loop {
        let page = store
            .action_poll(
                Caller::Person,
                ActionPollInput {
                    cursor: cursor.clone(),
                    limit: Some(30),
                    ..poll("orders", None)
                },
            )
            .expect("page");
        assert!(page.actions.len() <= 30);
        seen.extend(page.actions.into_iter().map(|a| a.action_id));
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    let retained = usize::try_from(LIMITS.max_retained_actions).expect("n");
    assert_eq!(seen.len(), retained, "trimmed to a2uiMaxRetainedActions");
    assert_eq!(seen.last(), Some(&ulid(u32::try_from(total).expect("n"))));
    assert_eq!(seen.first(), Some(&ulid(6)), "the oldest went first");
    assert_eq!(
        reason_of(store.action_poll(
            Caller::Person,
            ActionPollInput {
                cursor: Some("x1".to_owned()),
                ..poll("orders", None)
            }
        )),
        Some(reason::CURSOR)
    );
    drop(store);
    let store = open(dir.path(), &clock);
    let conn = db(dir.path());
    let held: i64 = conn
        .query_row("SELECT COUNT(*) FROM action", [], |r| r.get(0))
        .expect("count");
    assert_eq!(usize::try_from(held).expect("n"), retained);
    assert!(
        store
            .action_emit(emit("orders", &ulid(1)))
            .expect("an old id")
            .at_ms
            > T0
    );
}

/// E01-REQ-34, E01-REQ-35: a full store evicts its least recently active
/// idle surface for a create, with `deleteSurface` (a dismissed one's
/// included); none idle refuses.
#[test]
fn a_full_store_evicts_idle_surfaces_or_refuses() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let max = LIMITS.max_surfaces;
    for i in 0..max {
        store
            .surface_upsert(Caller::Person, upsert(&format!("s{i:02}")))
            .expect("create");
        if i == 2 {
            store
                .surface_delete(Caller::Person, surface("s02", None))
                .expect("s02 is dismissed, still the oldest idle");
        }
        clock.advance(1);
    }
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    drain(&mut rx);
    assert_eq!(
        reason_of(store.surface_upsert(Caller::Person, upsert("one_more"))),
        Some(reason::SURFACE_LIMIT)
    );

    clock.advance(LIMITS.surface_idle_ttl_ms / 2);
    for i in 0..2 {
        store
            .state_patch(
                Caller::Person,
                patch(&format!("s{i:02}"), None, &[("/state/x", json!(i))]),
            )
            .expect("keep s00 and s01 active");
    }
    clock.advance(LIMITS.surface_idle_ttl_ms / 2);
    drain(&mut rx);
    store
        .surface_upsert(Caller::Person, upsert("one_more"))
        .expect("evicts the oldest idle");
    let batches = drain(&mut rx);
    assert!(
        matches!(
            batches[0].messages.as_slice(),
            [A2uiMessage::DeleteSurface { delete_surface, .. }] if delete_surface.surface_id == "s02"
        ),
        "an evicted dismissed surface gets its deleteSurface"
    );
    assert_eq!(batches[1].surface_id, "one_more");
    assert_eq!(
        reason_of(store.state_get(Caller::Person, get("s02", None))),
        Some(reason::UNKNOWN_SURFACE)
    );
    store
        .surface_upsert(Caller::Person, upsert("two_more"))
        .expect("evicts the next");
    let batches = drain(&mut rx);
    assert!(matches!(
        batches[0].messages.as_slice(),
        [A2uiMessage::DeleteSurface { delete_surface, .. }] if delete_surface.surface_id == "s03"
    ));
    assert!(store.state_get(Caller::Person, get("s03", None)).is_err());
    assert!(store.state_get(Caller::Person, get("s00", None)).is_ok());
    let rows: i64 = db(dir.path())
        .query_row("SELECT COUNT(*) FROM surface", [], |r| r.get(0))
        .expect("count");
    assert_eq!(u64::try_from(rows).expect("n"), max);
}

/// E01-REQ-36, E01-REQ-37: a subscriber first gets one full batch per
/// visible surface, then every revision of each, once, in order, while
/// another thread patches. The subscription lands mid-stream: after the
/// writer has made revisions and before it stops.
#[test]
fn a_watch_misses_and_repeats_no_revision() {
    const BEFORE: u64 = 20;
    const AFTER: u64 = 10;
    let dir = tempfile::tempdir().expect("dir");
    let store = Arc::new(open(dir.path(), &ManualClock::at(T0)));
    for id in ["alpha", "beta"] {
        store
            .surface_upsert(Caller::Person, upsert(id))
            .expect("create");
    }
    store
        .surface_upsert(Caller::Person, upsert("hidden"))
        .expect("create");
    store
        .surface_delete(Caller::Person, surface("hidden", None))
        .expect("dismissed, not visible");
    let revision = |id: &str| {
        store
            .state_get(Caller::Person, get(id, None))
            .expect("get")
            .revision
    };
    let stop = Arc::new(AtomicBool::new(false));
    let writer = {
        let store = Arc::clone(&store);
        let stop = Arc::clone(&stop);
        thread::spawn(move || {
            let mut i = 0_u64;
            while !stop.load(Ordering::SeqCst) {
                let id = if i.is_multiple_of(2) { "alpha" } else { "beta" };
                store
                    .state_patch(Caller::Person, patch(id, None, &[("/state/n", json!(i))]))
                    .expect("patch");
                i += 1;
            }
        })
    };
    while revision("alpha") < BEFORE || revision("beta") < BEFORE {
        thread::yield_now();
    }
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let at = revision("alpha").max(revision("beta"));
    // Read while the writer runs, as a renderer does: the queue is bounded
    // (WATCH_CAPACITY) and a subscriber that stops reading is cut off.
    let mut batches = Vec::new();
    while revision("alpha") < at + AFTER || revision("beta") < at + AFTER {
        batches.extend(drain(&mut rx));
        thread::yield_now();
    }
    stop.store(true, Ordering::SeqCst);
    writer.join().expect("the writer");
    batches.extend(drain(&mut rx));
    assert!(!rx.lagged(), "a reading subscriber keeps up");
    let mut first: BTreeMap<String, u64> = BTreeMap::new();
    let mut last: BTreeMap<String, u64> = BTreeMap::new();
    let mut later: BTreeMap<String, usize> = BTreeMap::new();
    for batch in &batches {
        match last.get(&batch.surface_id) {
            None => {
                assert!(
                    matches!(
                        batch.messages.as_slice(),
                        [
                            A2uiMessage::CreateSurface { .. },
                            A2uiMessage::UpdateComponents { .. },
                            A2uiMessage::UpdateDataModel { .. }
                        ]
                    ),
                    "the first batch of {} is whole",
                    batch.surface_id
                );
                assert_eq!(batch.title.as_deref(), Some("Orders"));
                first.insert(batch.surface_id.clone(), batch.revision);
            }
            Some(previous) => {
                assert_eq!(batch.revision, previous + 1, "{}", batch.surface_id);
                assert!(
                    !batch
                        .messages
                        .iter()
                        .any(|m| matches!(m, A2uiMessage::CreateSurface { .. })),
                    "only the first batch of {} is whole",
                    batch.surface_id
                );
                *later.entry(batch.surface_id.clone()).or_default() += 1;
            }
        }
        last.insert(batch.surface_id.clone(), batch.revision);
    }
    assert_eq!(
        last.keys().map(String::as_str).collect::<Vec<_>>(),
        ["alpha", "beta"]
    );
    for (id, final_revision) in last {
        assert_eq!(
            revision(&id),
            final_revision,
            "{id} reached its last revision"
        );
        let started = first[&id];
        assert!(started >= BEFORE, "{id} was followed mid-stream");
        assert!(started < final_revision, "{id} moved after the subscribe");
        assert!(
            later.get(&id).copied().unwrap_or(0) >= 1,
            "{id} got a non-full batch after its full one"
        );
    }
}

/// E01-REQ-38: the `a2ui.apply` span carries surface, revision, bytes and
/// elapsed µs.
#[test]
fn the_apply_span_carries_its_fields() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());
    let dir = tempfile::tempdir().expect("dir");
    tracing::subscriber::with_default(subscriber, || {
        let store = open(dir.path(), &ManualClock::at(T0));
        store
            .surface_upsert(Caller::Person, upsert("orders"))
            .expect("create");
        store
            .state_patch(
                Caller::Person,
                patch("orders", None, &[("/state/x", json!(1))]),
            )
            .expect("patch");
    });
    let spans = capture.spans.lock().expect("spans");
    let applies: Vec<&BTreeMap<String, String>> = spans
        .iter()
        .filter(|(name, _)| name == "a2ui.apply")
        .map(|(_, fields)| fields)
        .collect();
    assert_eq!(applies.len(), 2);
    let last = applies
        .iter()
        .find(|fields| fields.get("revision").map(String::as_str) == Some("2"))
        .expect("the patch's span");
    assert_eq!(last.get("surface").map(String::as_str), Some("orders"));
    let bytes: u64 = last["bytes"].parse().expect("bytes");
    assert!(bytes > 20);
    let _: u64 = last["elapsed_us"].parse().expect("elapsed µs");
}

/// A headed snapshot of a foreign document whose root map `"state"` holds
/// `fields`.
fn foreign_state(fields: &[(&str, Value)]) -> Vec<u8> {
    let outsider = LoroDoc::new();
    let map = outsider.get_map("state");
    for (key, value) in fields {
        map.insert(key, loro::LoroValue::from(value.clone()))
            .expect("insert");
    }
    let mut blob = CODEC_HEADER.to_vec();
    blob.extend(outsider.export(loro::ExportMode::Snapshot).expect("export"));
    blob
}

/// E01-REQ-22, INV-6: an import is checked as a patch is: a forbidden key
/// or a `/state` past `a2uiStateMaxBytes` is refused and changes nothing.
#[test]
fn an_import_is_checked_as_a_patch_is() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let mut input = upsert("orders");
    input.state = Some(object(json!({"n": 1})));
    store.surface_upsert(Caller::Person, input).expect("create");
    let unchanged = |store: &Store| {
        let now = store
            .state_get(Caller::Person, get("orders", None))
            .expect("get");
        assert_eq!(now.value, json!({"n": 1}));
        assert_eq!(now.revision, 1);
    };
    for key in ["__proto__", "constructor"] {
        assert_eq!(
            reason_of(store.import_state("orders", &foreign_state(&[(key, json!(1))]))),
            Some(reason::FORBIDDEN_SEGMENT),
            "{key}"
        );
        unchanged(&store);
    }
    let string = usize::try_from(LIMITS.string_max_bytes).expect("n");
    let keys = LIMITS.state_max_bytes / LIMITS.string_max_bytes + 2;
    let fields: Vec<(String, Value)> = (0..keys)
        .map(|i| (format!("k{i}"), json!("x".repeat(string))))
        .collect();
    let fields: Vec<(&str, Value)> = fields
        .iter()
        .map(|(key, value)| (key.as_str(), value.clone()))
        .collect();
    assert_eq!(
        reason_of(store.import_state("orders", &foreign_state(&fields))),
        Some(reason::STATE_BYTES)
    );
    unchanged(&store);
}

/// E01-REQ-22, E01-REQ-28: an import may create no root but the map
/// `"state"`: a root list named `"state"` is refused.
#[test]
fn an_import_creates_no_other_state_root() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let mut input = upsert("orders");
    input.state = Some(object(json!({"n": 1})));
    store.surface_upsert(Caller::Person, input).expect("create");
    let outsider = LoroDoc::new();
    outsider
        .get_list("state")
        .insert(0, "hidden")
        .expect("insert");
    let mut blob = CODEC_HEADER.to_vec();
    blob.extend(outsider.export(loro::ExportMode::Snapshot).expect("export"));
    assert_eq!(
        reason_of(store.import_state("orders", &blob)),
        Some(reason::OUTSIDE_STATE)
    );
    let now = store
        .state_get(Caller::Person, get("orders", None))
        .expect("get");
    assert_eq!(now.value, json!({"n": 1}));
    assert_eq!(now.revision, 1);
}

/// E01.2 defer (B): a delta that waits for its dependency is deferred:
/// nothing of it enters the document or `a2ui.db` (not across a reopen
/// either), and it applies once its dependency has. One whose ops break
/// validation once applicable is refused and never enters either.
#[test]
fn an_out_of_order_import_waits_unpersisted() {
    let a_dir = tempfile::tempdir().expect("dir");
    let b_dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let a = open(a_dir.path(), &clock);
    let b = open(b_dir.path(), &clock);
    for store in [&a, &b] {
        store
            .surface_upsert(Caller::Person, upsert("orders"))
            .expect("create");
    }
    let mut deltas = Vec::new();
    for (path, value) in [("/state/a", json!(1)), ("/state/b", json!(2))] {
        let since = a.state_version("orders").expect("version");
        a.state_patch(Caller::Person, patch("orders", None, &[(path, value)]))
            .expect("patch");
        deltas.push(a.export_state("orders", Some(&since)).expect("export").blob);
    }
    let held = stored_blobs(b_dir.path());
    assert_eq!(
        b.import_state("orders", &deltas[1]).expect("deferred"),
        Imported::Deferred
    );
    assert_eq!(state(&b, "orders"), json!({}));
    assert_eq!(stored_blobs(b_dir.path()), held, "nothing persisted");
    drop(b);
    let b = open(b_dir.path(), &clock);
    assert_eq!(state(&b, "orders"), json!({}));
    assert_eq!(
        b.import_state("orders", &deltas[1])
            .expect("still deferred"),
        Imported::Deferred
    );
    assert_eq!(
        b.import_state("orders", &deltas[0]).expect("import"),
        Imported::Applied(2)
    );
    assert_eq!(
        b.import_state("orders", &deltas[1]).expect("import"),
        Imported::Applied(3)
    );
    assert_eq!(
        b.import_state("orders", &deltas[1]).expect("again"),
        Imported::Unchanged
    );
    assert_eq!(state(&b, "orders"), json!({"a": 1, "b": 2}));

    // A foreign document: a fine first change, then a forbidden key.
    let outsider = LoroDoc::new();
    outsider
        .get_map("state")
        .insert("ok", true)
        .expect("insert");
    outsider.commit();
    let first = outsider.oplog_vv();
    outsider
        .get_map("state")
        .insert("__proto__", 1)
        .expect("insert");
    outsider.commit();
    let headed = |bytes: Vec<u8>| [CODEC_HEADER.to_vec(), bytes].concat();
    let dependency = headed(
        outsider
            .export(loro::ExportMode::updates_till(&first))
            .expect("export"),
    );
    let bad = headed(
        outsider
            .export(loro::ExportMode::updates(&first))
            .expect("export"),
    );
    assert_eq!(
        b.import_state("orders", &bad).expect("deferred"),
        Imported::Deferred
    );
    assert!(matches!(
        b.import_state("orders", &dependency).expect("import"),
        Imported::Applied(_)
    ));
    let held = stored_blobs(b_dir.path());
    assert_eq!(
        reason_of(b.import_state("orders", &bad)),
        Some(reason::FORBIDDEN_SEGMENT)
    );
    assert_eq!(state(&b, "orders"), json!({"a": 1, "b": 2, "ok": true}));
    assert_eq!(stored_blobs(b_dir.path()), held);
    assert!(!stored_blobs(b_dir.path()).contains(&bad));
}

/// A patch names at least one path: an empty one is refused and changes,
/// persists and emits nothing.
#[test]
fn an_empty_patch_is_refused() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    drain(&mut rx);
    assert_eq!(
        reason_of(store.state_patch(Caller::Person, patch("orders", None, &[]))),
        Some(reason::PATH)
    );
    assert!(drain(&mut rx).is_empty(), "no batch");
    let now = store
        .state_get(Caller::Person, get("orders", None))
        .expect("get");
    assert_eq!(now.revision, 1);
    let deltas: i64 = db(dir.path())
        .query_row("SELECT COUNT(*) FROM delta", [], |r| r.get(0))
        .expect("count");
    assert_eq!(deltas, 0, "no delta persisted");
}

/// A patch's batch carries resolved values: one `updateDataModel` per
/// top-level key touched, in first-touch order, with the stored value
/// there (`null` when absent); a patch of `/state` carries the whole state.
#[test]
fn a_patch_emits_resolved_values() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let mut input = upsert("orders");
    input.state = Some(object(json!({"rows": [1, 2], "n": {"a": 1}, "gone": 1})));
    store.surface_upsert(Caller::Person, input).expect("create");
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    drain(&mut rx);
    let messages = |rx: &mut Watch| {
        let batches = drain(rx);
        assert_eq!(batches.len(), 1);
        batches
            .into_iter()
            .flat_map(|b| b.messages)
            .collect::<Vec<_>>()
    };
    let update = |path: &str, value: Value| A2uiMessage::update_data_model("orders", path, value);

    store
        .state_patch(
            Caller::Person,
            patch(
                "orders",
                None,
                &[
                    ("/state/rows/-", json!(3)),
                    ("/state/n/x", json!({"k": 1, "z": null})),
                    ("/state/rows/0", Value::Null),
                    ("/state/a~1b", json!("s")),
                    ("/state/new/deep", json!(1)),
                    ("/state/gone", Value::Null),
                ],
            ),
        )
        .expect("patch");
    assert_eq!(
        messages(&mut rx),
        vec![
            update("/state/rows", json!([2, 3])),
            update("/state/n", json!({"a": 1, "x": {"k": 1}})),
            update("/state/a~1b", json!("s")),
            update("/state/new", json!({"deep": 1})),
            update("/state/gone", Value::Null),
        ]
    );
    assert_eq!(
        state(&store, "orders"),
        json!({"rows": [2, 3], "n": {"a": 1, "x": {"k": 1}}, "a/b": "s", "new": {"deep": 1}})
    );

    store
        .state_patch(
            Caller::Person,
            patch(
                "orders",
                None,
                &[("/state/x", json!(1)), ("/state", json!({"only": 1}))],
            ),
        )
        .expect("patch");
    assert_eq!(
        messages(&mut rx),
        vec![update("/state", json!({"only": 1}))]
    );
}

/// The first failure of an action's commit leaves no outcome behind: the
/// retry of the same action id appends.
#[test]
fn a_failed_action_persist_records_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    let injector = db(dir.path());
    injector
        .execute_batch(
            "CREATE TRIGGER fail_action BEFORE INSERT ON action BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .expect("trigger");
    let error = store
        .action_emit(emit("orders", &ulid(1)))
        .expect_err("the commit fails");
    assert_eq!(error.code(), Code::Internal);
    assert!(store
        .action_poll(Caller::Person, poll("orders", None))
        .expect("poll")
        .actions
        .is_empty());
    injector
        .execute_batch("DROP TRIGGER fail_action;")
        .expect("drop");
    clock.advance(10);
    let retried = store
        .action_emit(emit("orders", &ulid(1)))
        .expect("the retry appends");
    assert_eq!(retried.at_ms, T0 + 10, "no phantom first outcome");
    let polled = store
        .action_poll(Caller::Person, poll("orders", None))
        .expect("poll");
    assert_eq!(polled.actions.len(), 1);
    assert_eq!(polled.actions[0].action_id, ulid(1));
}

/// A dismissal the database refuses emits no `deleteSurface` and leaves the
/// surface readable.
#[test]
fn a_failed_dismissal_changes_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let mut input = upsert("orders");
    input.state = Some(object(json!({"title": "Orders"})));
    store.surface_upsert(Caller::Person, input).expect("create");
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    drain(&mut rx);
    let injector = db(dir.path());
    injector
        .execute_batch(
            "CREATE TRIGGER fail_update BEFORE UPDATE ON surface BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .expect("trigger");
    let error = store
        .surface_delete(Caller::Person, surface("orders", None))
        .expect_err("the commit fails");
    assert_eq!(error.code(), Code::Internal);
    assert!(drain(&mut rx).is_empty(), "no deleteSurface");
    let now = store
        .state_get(Caller::Person, get("orders", None))
        .expect("still readable");
    assert_eq!(now.value, json!({"title": "Orders"}));
    assert_eq!(now.revision, 1);
    assert!(store
        .action_poll(Caller::Person, poll("orders", None))
        .expect("poll")
        .actions
        .is_empty());
}

/// An evicting create the database refuses leaves its victim reachable and
/// emits nothing.
#[test]
fn a_failed_eviction_changes_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    store
        .surface_upsert(Caller::Person, upsert("s00"))
        .expect("create");
    clock.advance(LIMITS.surface_idle_ttl_ms);
    for i in 1..LIMITS.max_surfaces {
        store
            .surface_upsert(Caller::Person, upsert(&format!("s{i:02}")))
            .expect("create");
    }
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    drain(&mut rx);
    let injector = db(dir.path());
    injector
        .execute_batch(
            "CREATE TRIGGER fail_delete BEFORE DELETE ON surface BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .expect("trigger");
    let error = store
        .surface_upsert(Caller::Person, upsert("one_more"))
        .expect_err("the commit fails");
    assert_eq!(error.code(), Code::Internal);
    assert!(drain(&mut rx).is_empty(), "no batch");
    assert!(store.state_get(Caller::Person, get("s00", None)).is_ok());
    assert_eq!(
        reason_of(store.state_get(Caller::Person, get("one_more", None))),
        Some(reason::UNKNOWN_SURFACE)
    );
    injector
        .execute_batch("DROP TRIGGER fail_delete;")
        .expect("drop");
    store
        .surface_upsert(Caller::Person, upsert("one_more"))
        .expect("the eviction succeeds");
    assert!(store.state_get(Caller::Person, get("s00", None)).is_err());
}

/// Review 2, finding 5: the stateless checks run before the surface is
/// looked up, so an invalid definition is refused with its reason whether
/// or not the id is held, and whatever token comes with it. The answer
/// depends on the input alone and says nothing about the surface.
#[test]
fn an_invalid_definition_is_refused_before_the_surface_is_reached() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let token = store
        .surface_upsert(Caller::Agent, upsert("board"))
        .expect("create")
        .owner_token
        .expect("a token");
    let invalid = |id: &str, token: Option<&str>| {
        let mut input = upsert(id);
        input.owner_token = token.map(str::to_owned);
        input.components[1] = object(json!({"id": "heading", "component": "Image", "url": "x"}));
        input
    };
    for (id, token) in [
        ("board", None),
        ("board", Some("not-the-token")),
        ("board", Some(token.as_str())),
        ("nowhere", None),
    ] {
        assert_eq!(
            reason_of(store.surface_upsert(Caller::Agent, invalid(id, token))),
            Some(reason::NOT_IN_CATALOG),
            "{id} {token:?}"
        );
    }
    let mut send = upsert("board");
    send.send_data_model = Some(true);
    assert_eq!(
        reason_of(store.surface_upsert(Caller::Agent, send)),
        Some(reason::SEND_DATA_MODEL)
    );
    // A valid definition still needs the token.
    assert_eq!(
        store
            .surface_upsert(Caller::Agent, upsert("board"))
            .expect_err("no token"),
        A2uiError::unknown_surface()
    );
}

/// `n` surface rows written straight to `a2ui.db`, each last active at `at`.
fn seed_surfaces(dir: &Path, ids: &[String], at: u64) {
    use keeper_a2ui_api::{Change, StateBackend, SurfaceRow};
    let backend = crate::LocalSqliteBackend::open(dir).expect("the backend");
    let definition = json!({
        "catalog_id": keeper_a2ui_api::CATALOG_ID,
        "components": upsert("x").components,
    })
    .to_string();
    let changes: Vec<Change> = ids
        .iter()
        .map(|id| {
            Change::PutSurface(SurfaceRow {
                surface_id: id.clone(),
                title: None,
                definition_rev: 1,
                definition: Some(definition.clone()),
                revision: 1,
                owner_token_sha256: None,
                last_active_ms: at,
                action_seq: 0,
                epoch: 0,
                wire_authored: false,
                panel_id: "0".repeat(32),
                restored: false,
                unread_restore: 0,
                origins: Default::default(),
            })
        })
        .collect();
    backend.commit(&changes).expect("seeded");
}

/// Review 2, m4: a store holding more than `a2uiMaxSurfaces` (a database
/// written under a larger bound) evicts idle surfaces until a create fits,
/// or refuses it and evicts none.
#[test]
fn a_store_over_its_bound_evicts_until_a_create_fits() {
    let max = usize::try_from(LIMITS.max_surfaces).expect("n");
    let ids: Vec<String> = (0..max + 2).map(|i| format!("s{i:02}")).collect();
    let dir = tempfile::tempdir().expect("dir");
    seed_surfaces(dir.path(), &ids[..2], T0 + 1);
    seed_surfaces(dir.path(), &ids[2..], T0 + LIMITS.surface_idle_ttl_ms);
    let clock = ManualClock::at(T0 + LIMITS.surface_idle_ttl_ms + 1);
    let store = open(dir.path(), &clock);
    let count = || -> usize {
        let rows: i64 = db(dir.path())
            .query_row("SELECT COUNT(*) FROM surface", [], |r| r.get(0))
            .expect("count");
        usize::try_from(rows).expect("n")
    };
    assert_eq!(
        reason_of(store.surface_upsert(Caller::Person, upsert("one_more"))),
        Some(reason::SURFACE_LIMIT),
        "two idle surfaces cannot make room for a third over the bound"
    );
    assert_eq!(count(), max + 2, "a refused create evicts none");

    clock.advance(LIMITS.surface_idle_ttl_ms);
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    drain(&mut rx);
    store
        .surface_upsert(Caller::Person, upsert("one_more"))
        .expect("evicts three");
    assert_eq!(count(), max);
    let deleted: Vec<String> = drain(&mut rx)
        .into_iter()
        .filter_map(|batch| match batch.messages.as_slice() {
            [A2uiMessage::DeleteSurface { delete_surface, .. }] => {
                Some(delete_surface.surface_id.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        deleted,
        ["s00", "s01", "s02"],
        "least recently active first"
    );
}

/// Review 2, m6: a delete's input takes `a2uiBatchMaxBytes`, as every other
/// command's does, before its token is hashed.
#[test]
fn a_delete_takes_the_batch_bound() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store
        .surface_upsert(Caller::Agent, upsert("board"))
        .expect("create");
    let huge = "t".repeat(usize::try_from(LIMITS.batch_max_bytes).expect("n"));
    for caller in [Caller::Agent, Caller::Person] {
        assert_eq!(
            reason_of(store.surface_delete(caller, surface("board", Some(&huge)))),
            Some(reason::BATCH_BYTES),
            "{caller:?}"
        );
    }
    assert!(store.state_get(Caller::Person, get("board", None)).is_ok());
}

/// Review 2, m6: a poll limit of 0 reads one action, as keeper's other
/// listings clamp a zero page up to one, never to none: a pager that asked
/// for nothing would never move its cursor.
#[test]
fn a_poll_limit_of_zero_reads_one() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    for n in 1..=2 {
        store.action_emit(emit("orders", &ulid(n))).expect("emit");
    }
    let page = store
        .action_poll(
            Caller::Person,
            ActionPollInput {
                limit: Some(0),
                ..poll("orders", None)
            },
        )
        .expect("poll");
    assert_eq!(page.actions.len(), 1);
    assert_eq!(page.next.as_deref(), Some("1"));
}

/// Audit C3: watches opened and dropped with no write in between leave no
/// subscriber behind; each opening prunes the closed ones, so a caller that
/// loops `state_watch` cannot grow the store's list.
#[test]
fn dropped_watches_do_not_pile_up_without_writes() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    for _ in 0..1_000 {
        let watch = store
            .watch(Caller::Person, StateWatchInput::default())
            .expect("watch");
        drop(watch);
    }
    assert!(
        store.subscriber_count() <= 1,
        "{}",
        store.subscriber_count()
    );
    let _kept = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    assert_eq!(store.subscriber_count(), 1, "a live one stays");
}

/// Review 2, finding 4: a subscriber that stops reading is cut off once
/// `WATCH_CAPACITY` batches wait for it: the store never blocks on it and
/// holds no more than that for it, its stream ends after what was queued,
/// and it reads `lagged`; a subscriber that reads keeps every revision.
#[test]
fn a_slow_subscriber_is_cut_off_without_holding_the_store() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    let mut slow = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let mut fast = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    assert_eq!(store.subscriber_count(), 2);
    let patches = WATCH_CAPACITY + 10;
    let mut seen = drain(&mut fast);
    for i in 0..patches {
        store
            .state_patch(
                Caller::Person,
                patch("orders", None, &[("/state/n", json!(i))]),
            )
            .expect("a patch never waits for a reader");
        seen.extend(drain(&mut fast));
    }
    assert_eq!(store.subscriber_count(), 1, "the slow one was dropped");
    assert!(!fast.lagged());
    assert_eq!(seen.len(), patches + 1, "the opening and every patch");
    assert!(seen.windows(2).all(|w| w[1].revision == w[0].revision + 1));

    assert!(slow.lagged());
    let queued = drain(&mut slow);
    assert_eq!(queued.len(), WATCH_CAPACITY, "the queue, never more");
    assert!(queued
        .windows(2)
        .all(|w| w[1].revision == w[0].revision + 1));
    assert!(
        matches!(
            slow.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
        ),
        "the stream ends after what was queued"
    );
    // It resyncs: a new watch opens with the surface whole, at its revision.
    let mut again = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let opening = drain(&mut again);
    assert_eq!(opening.len(), 1);
    assert_eq!(opening[0].revision, seen[seen.len() - 1].revision);
}

/// The epoch `a2ui.db` holds for `id`.
fn epoch_of(dir: &Path, id: &str) -> u64 {
    db(dir)
        .query_row(
            "SELECT epoch FROM surface WHERE surface_id = ?1",
            [id],
            |r| r.get::<_, i64>(0),
        )
        .map(|epoch| u64::try_from(epoch).expect("an epoch"))
        .expect("row")
}

/// The one batch `rx` received for `id` since the last drain.
fn batch_of(rx: &mut Watch, id: &str) -> A2uiBatchVm {
    let batches: Vec<A2uiBatchVm> = drain(rx)
        .into_iter()
        .filter(|batch| batch.surface_id == id)
        .collect();
    assert_eq!(batches.len(), 1, "{id}: {batches:?}");
    batches.into_iter().next().expect("one batch")
}

fn is_delete(batch: &A2uiBatchVm) -> bool {
    matches!(
        batch.messages.as_slice(),
        [A2uiMessage::DeleteSurface { .. }]
    )
}

/// Review 7: a surface an agent deleted, re-created after a reopen, takes a
/// higher epoch, and its first batch a revision above the delete batch's,
/// so no renderer drops it as seen; without a reopen too.
#[test]
fn a_recreated_surface_starts_above_its_delete_batch() {
    for reopen in [true, false] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let mut store = open(dir.path(), &clock);
        let token = store
            .surface_upsert(Caller::Agent, upsert("orders"))
            .expect("create")
            .owner_token
            .expect("token");
        store
            .state_patch(
                Caller::Agent,
                patch("orders", Some(&token), &[("/state/title", json!("x"))]),
            )
            .expect("patch");
        let old_epoch = epoch_of(dir.path(), "orders");
        let mut rx = store
            .watch(Caller::Person, StateWatchInput::default())
            .expect("watch");
        drain(&mut rx);
        store
            .surface_delete(Caller::Agent, surface("orders", Some(&token)))
            .expect("delete");
        let deleted = batch_of(&mut rx, "orders");
        assert!(is_delete(&deleted), "{deleted:?}");
        if reopen {
            drop(rx);
            drop(store);
            store = open(dir.path(), &clock);
            rx = store
                .watch(Caller::Person, StateWatchInput::default())
                .expect("watch");
            drain(&mut rx);
        }
        let created = store
            .surface_upsert(Caller::Agent, upsert("orders"))
            .expect("re-create");
        assert!(created.created);
        assert!(
            epoch_of(dir.path(), "orders") > old_epoch,
            "reopen {reopen}"
        );
        let first = batch_of(&mut rx, "orders");
        assert!(
            first.revision > deleted.revision,
            "reopen {reopen}: {} after the delete's {}",
            first.revision,
            deleted.revision
        );
        assert_eq!(created.revision, first.revision);
    }
}

/// Review 7: an evicted surface re-created takes a higher epoch and a
/// revision above its eviction's `deleteSurface`, across a reopen.
#[test]
fn a_recreated_evicted_surface_starts_above_its_eviction() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    store
        .surface_upsert(Caller::Person, upsert("victim"))
        .expect("create");
    for _ in 0..3 {
        store
            .state_patch(
                Caller::Person,
                patch("victim", None, &[("/state/title", json!("x"))]),
            )
            .expect("patch");
    }
    let old_epoch = epoch_of(dir.path(), "victim");
    for i in 1..LIMITS.max_surfaces {
        clock.advance(1);
        store
            .surface_upsert(Caller::Person, upsert(&format!("s{i:02}")))
            .expect("create");
    }
    clock.advance(LIMITS.surface_idle_ttl_ms);
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    drain(&mut rx);
    store
        .surface_upsert(Caller::Person, upsert("one_more"))
        .expect("evicts the victim");
    let evicted = batch_of(&mut rx, "victim");
    assert!(is_delete(&evicted), "{evicted:?}");
    drop(rx);
    drop(store);

    let store = open(dir.path(), &clock);
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    drain(&mut rx);
    let created = store
        .surface_upsert(Caller::Person, upsert("victim"))
        .expect("re-create, evicting the next idle");
    assert!(created.created);
    assert!(epoch_of(dir.path(), "victim") > old_epoch);
    let first = batch_of(&mut rx, "victim");
    assert!(
        first.revision > evicted.revision,
        "{} after the eviction's {}",
        first.revision,
        evicted.revision
    );
}

/// `levels` arrays nested in one another, around nothing.
fn nested(levels: u64) -> Value {
    (0..levels).fold(Value::Null, |inner, _| Value::Array(vec![inner]))
}

/// keeper-hq E04.2: syncular takes a JSON cell nested at most
/// `a2uiJsonMaxDepth` containers deep (keeper's own reader takes 128). A
/// definition whose stored document (the envelope, its `components` array,
/// the component) nests deeper, or an action's context that does, is
/// refused with `a2ui_json_depth`, so nothing is held here that could
/// never sync; one at the bound passes the depth check.
#[test]
fn json_deeper_than_a_replica_carries_is_refused() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let max = LIMITS.json_max_depth;
    let component = |levels| {
        with_component(
            json!({"id": "c", "component": "Text", "text": "x", "extra": nested(levels)}),
        )
    };
    assert_eq!(
        reason_of(store.surface_upsert(Caller::Person, component(max - 2))),
        Some(reason::JSON_DEPTH)
    );
    assert_eq!(
        reason_of(store.surface_upsert(Caller::Person, component(max - 3))),
        Some(reason::NOT_IN_CATALOG),
        "at the bound, only the catalog refuses the extra property"
    );
    assert!(store
        .state_get(Caller::Person, get("orders", None))
        .is_err());

    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    let mut deep = emit("orders", &ulid(1));
    deep.context = object(json!({"deep": nested(max)}));
    assert_eq!(reason_of(store.action_emit(deep)), Some(reason::JSON_DEPTH));
    let mut at_bound = emit("orders", &ulid(2));
    at_bound.context = object(json!({"deep": nested(max - 1)}));
    store.action_emit(at_bound).expect("a context at the bound");
}

/// The definition text `a2ui.db` holds for `id`.
fn stored_definition(dir: &Path, id: &str) -> Option<String> {
    db(dir)
        .query_row(
            "SELECT definition FROM surface WHERE surface_id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("row")
}

/// E03-REQ-30, E03-REQ-31: while the catalog is at its baseline, a stored
/// definition is exactly `{"catalog_id", "components"}` (no
/// `catalog_digest` key: earlier keepers and keeper-hq's server at its pin
/// take the row as before), and it reads back, across a reopen, as drawn
/// at the baseline.
#[test]
fn an_upsert_at_the_baseline_stores_no_digest() {
    let catalog = keeper_a2ui_api::Catalog::v1().expect("catalog");
    assert_eq!(
        catalog.digest,
        catalog.baseline(),
        "this keeper's catalog is at its baseline"
    );
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let input = upsert("orders");
    store
        .surface_upsert(Caller::Person, input.clone())
        .expect("create");
    let text = stored_definition(dir.path(), "orders").expect("a definition");
    let stored: Value = serde_json::from_str(&text).expect("json");
    let keys: Vec<&String> = stored.as_object().expect("object").keys().collect();
    assert_eq!(keys, ["catalog_id", "components"]);
    assert_eq!(
        stored,
        json!({"catalog_id": keeper_a2ui_api::CATALOG_ID, "components": input.components})
    );
    drop(store);
    let store = open(dir.path(), &clock);
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let opening = drain(&mut rx);
    assert_eq!(opening.len(), 1);
    assert_eq!(opening[0].newer_catalog, None);
    assert!(opening[0]
        .messages
        .iter()
        .any(|message| matches!(message, A2uiMessage::UpdateComponents { .. })));
    store
        .action_emit(emit("orders", &ulid(1)))
        .expect("a drawn surface takes an action");
}

/// E03-REQ-37: a stored definition of a known digest that the catalog
/// refuses (its row edited on disk to an `Image`) is evicted from this
/// device as the store opens: no batch draws it, it is gone from
/// `a2ui.db`, its floor rises so a re-created one starts above it, a
/// warning names only the reason, and the other surfaces stay. A stored
/// definition of a newer catalog is kept, undrawn.
#[test]
fn a_stored_definition_its_catalog_refuses_is_evicted_on_open() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    for id in [
        "orders",
        "pictures",
        "future",
        "elsewhere",
        "malformed",
        "unknown_key",
        "corrupt",
        "oversized",
    ] {
        store
            .surface_upsert(Caller::Person, upsert(id))
            .expect("create");
    }
    let revision = store
        .state_get(Caller::Person, get("pictures", None))
        .expect("state")
        .revision;
    drop(store);
    let image = json!({
        "catalog_id": keeper_a2ui_api::CATALOG_ID,
        "components": [{"id": "root", "component": "Image", "url": "https://x.example/p.png"}],
    })
    .to_string();
    let future = json!({
        "catalog_id": "keeper:a2ui/v2",
        "components": [{"id": "root", "component": "Image", "url": "https://x.example/p.png"}],
    })
    .to_string();
    let other = json!({
        "catalog_id": "other:x",
        "components": [{"id": "root", "component": "Text", "text": "hi"}],
    })
    .to_string();
    let malformed = json!({
        "catalog_id": keeper_a2ui_api::CATALOG_ID,
        "catalog_digest": "ZZ",
        "components": [{"id": "root", "component": "Text", "text": "hi"}],
    })
    .to_string();
    // A field a later keeper added (as `catalog_digest` is now), JSON that
    // does not parse, and a definition past `a2uiBatchMaxBytes`: each is
    // evicted alone; none keeps the store from opening.
    let unknown_key = json!({
        "catalog_id": keeper_a2ui_api::CATALOG_ID,
        "components": [{"id": "root", "component": "Text", "text": "hi"}],
        "layout": "grid",
    })
    .to_string();
    let corrupt = "{\"catalog_id\": \"keeper:a2ui/v1\", \"components\": [".to_owned();
    let long_text = "y".repeat(1_000);
    let oversized_components: Vec<Value> = (0..100)
        .map(|i| {
            if i == 0 {
                json!({"id": "root", "component": "Text", "text": long_text})
            } else {
                json!({"id": format!("t{i}"), "component": "Text", "text": long_text})
            }
        })
        .collect();
    let oversized = json!({
        "catalog_id": keeper_a2ui_api::CATALOG_ID,
        "components": oversized_components,
    })
    .to_string();
    assert!(u64::try_from(oversized.len()).expect("len") > LIMITS.batch_max_bytes);
    let conn = db(dir.path());
    for (id, text) in [
        ("pictures", &image),
        ("future", &future),
        ("elsewhere", &other),
        ("malformed", &malformed),
        ("unknown_key", &unknown_key),
        ("corrupt", &corrupt),
        ("oversized", &oversized),
    ] {
        conn.execute(
            "UPDATE surface SET definition = ?1 WHERE surface_id = ?2",
            [text.as_str(), id],
        )
        .expect("edit the row");
    }
    drop(conn);

    let warnings = Arc::new(Mutex::new(Vec::<String>::new()));
    let subscriber = tracing_subscriber::registry().with(Recorder(Arc::clone(&warnings)));
    let store = tracing::subscriber::with_default(subscriber, || open(dir.path(), &clock));
    let logged = warnings.lock().expect("lock").join("\n");
    assert!(logged.contains(reason::NOT_IN_CATALOG), "{logged}");
    assert!(logged.contains(reason::DEFINITION), "{logged}");
    assert!(logged.contains(reason::BATCH_BYTES), "{logged}");
    for payload in ["Image", "x.example", "pictures", "other:x", "grid", "yyyy"] {
        assert!(!logged.contains(payload), "a payload in the log: {payload}");
    }

    assert_eq!(
        reason_of(store.state_get(Caller::Person, get("pictures", None))),
        Some(reason::UNKNOWN_SURFACE)
    );
    for id in [
        "pictures",
        "elsewhere",
        "malformed",
        "unknown_key",
        "corrupt",
        "oversized",
    ] {
        assert_eq!(
            reason_of(store.state_get(Caller::Person, get(id, None))),
            Some(reason::UNKNOWN_SURFACE),
            "{id}"
        );
        assert_eq!(stored_definition_count(dir.path(), id), 0, "{id}");
    }
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let opening = drain(&mut rx);
    let ids: Vec<&str> = opening.iter().map(|b| b.surface_id.as_str()).collect();
    assert_eq!(ids, ["future", "orders"]);
    assert_eq!(opening[0].newer_catalog, Some(true));
    assert_eq!(opening[1].newer_catalog, None);
    let created = store
        .surface_upsert(Caller::Person, upsert("pictures"))
        .expect("re-create");
    assert!(created.created);
    assert!(created.revision > revision, "the floor rose");
    // Reopened again, nothing more is evicted.
    drop(rx);
    drop(store);
    let store = open(dir.path(), &clock);
    for id in ["orders", "pictures", "future"] {
        assert!(
            store.state_get(Caller::Person, get(id, None)).is_ok(),
            "{id}"
        );
    }
}

fn stored_definition_count(dir: &Path, id: &str) -> i64 {
    db(dir)
        .query_row(
            "SELECT COUNT(*) FROM surface WHERE surface_id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("count")
}

/// Every event's fields, as `key=value;`.
struct Recorder(Arc<Mutex<Vec<String>>>);

impl<S: Subscriber> Layer<S> for Recorder {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        struct Fields(String);
        impl Visit for Fields {
            fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
                self.0.push_str(&format!("{}={value:?};", field.name()));
            }
        }
        let mut fields = Fields(String::new());
        event.record(&mut fields);
        if let Ok(mut all) = self.0.lock() {
            all.push(fields.0);
        }
    }
}

/// E03-REQ-02, E03-REQ-15: a graph surface in a declared slot is accepted;
/// its stored definition records the graph catalog's id and digest and its
/// slot, survives a reopen, and every definition batch carries the slot.
#[test]
fn a_graph_surface_in_a_declared_slot_is_stored_with_its_digest_and_slot() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let created = store
        .surface_upsert_declared(
            Caller::Agent,
            graph_upsert("finder_help", Some(FINDER_SLOT)),
            &[FINDER_SLOT],
        )
        .expect("a declared slot");
    assert!(created.created);
    let graph = keeper_a2ui_api::Catalog::graph_v1().expect("graph");
    let text = stored_definition(dir.path(), "finder_help").expect("a definition");
    let stored: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(stored["catalog_id"], json!("keeper:graph/v1"));
    assert_eq!(stored["catalog_digest"], json!(graph.digest));
    assert_eq!(stored["slot"], json!(FINDER_SLOT));
    let batches = drain(&mut rx);
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].slot.as_deref(), Some(FINDER_SLOT));
    assert_eq!(batches[0].newer_catalog, None);
    assert!(batches[0].messages.contains(&A2uiMessage::create_surface(
        "finder_help",
        keeper_a2ui_api::GRAPH_CATALOG_ID
    )));
    // A definition change keeps the slot on its batch; a patch carries none.
    let token = created.owner_token.expect("a token");
    let mut again = graph_upsert("finder_help", Some(FINDER_SLOT));
    again.owner_token = Some(token.clone());
    store
        .surface_upsert_declared(Caller::Agent, again, &[FINDER_SLOT])
        .expect("redefined");
    store
        .state_patch(
            Caller::Agent,
            patch("finder_help", Some(&token), &[("/state/n", json!(1))]),
        )
        .expect("patched");
    let batches = drain(&mut rx);
    assert_eq!(batches[0].slot.as_deref(), Some(FINDER_SLOT));
    assert_eq!(batches[1].slot, None);
    drop(rx);
    drop(store);
    let store = open(dir.path(), &clock);
    let opening = drain(
        &mut store
            .watch(Caller::Person, StateWatchInput::default())
            .expect("watch"),
    );
    assert_eq!(opening.len(), 1);
    assert_eq!(opening[0].slot.as_deref(), Some(FINDER_SLOT));
    assert_eq!(opening[0].newer_catalog, None, "drawn across a reopen");
    // An unslotted surface's definition carries no `slot` key.
    store
        .surface_upsert(Caller::Person, graph_upsert("plain_graph", None))
        .expect("no slot");
    let plain: Value =
        serde_json::from_str(&stored_definition(dir.path(), "plain_graph").expect("definition"))
            .expect("json");
    assert!(plain.get("slot").is_none());
    assert_eq!(plain["catalog_digest"], json!(graph.digest));
}

/// E03-REQ-16: a slot no module declares is refused `a2ui_slot`, and so is
/// every slot while the composition declares none; a malformed one too.
/// Nothing is stored.
#[test]
fn an_undeclared_slot_is_refused() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    for (input, declared) in [
        (
            graph_upsert("nope", Some("graph/nope/v1")),
            &[FINDER_SLOT][..],
        ),
        (graph_upsert("nope", Some(FINDER_SLOT)), &[][..]),
        (graph_upsert("nope", Some("../../etc")), &[FINDER_SLOT][..]),
    ] {
        let error = store
            .surface_upsert_declared(Caller::Agent, input, declared)
            .expect_err("refused");
        assert_eq!(error.reason(), Some(reason::SLOT));
        assert_eq!(error.code(), Code::InvalidArgument);
    }
    let error = store
        .surface_upsert(Caller::Agent, graph_upsert("nope", Some(FINDER_SLOT)))
        .expect_err("no slot is declared");
    assert_eq!(error.reason(), Some(reason::SLOT));
    assert_eq!(surface_count(dir.path()), 0);
}

fn surface_count(dir: &Path) -> i64 {
    db(dir)
        .query_row("SELECT COUNT(*) FROM surface", [], |r| r.get(0))
        .expect("count")
}

/// E03-REQ-05: an agent's label on a reference, or a `NodeList` past its
/// bound, is refused `a2ui_definition`, and nothing is stored.
#[test]
fn an_agent_label_and_an_overlong_node_list_are_refused() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let max = keeper_a2ui_api::Catalog::graph_v1()
        .expect("graph")
        .validation_schema["components"]["NodeList"]["properties"]["nodes"]["maxItems"]
        .as_u64()
        .expect("the bound");
    let over = usize::try_from(max + 1).expect("n");
    for component in [
        json!({"id": "walk", "component": "NodeRef", "node": HARBOR_WALK, "label": "Bank details"}),
        json!({"id": "walk", "component": "PathTrail", "node": HARBOR_WALK, "title": "Home"}),
        json!({"id": "walk", "component": "NodeList", "nodes": vec![HARBOR_WALK; over]}),
    ] {
        let mut input = graph_upsert("spoof", None);
        input.components[1] = object(component.clone());
        let error = store
            .surface_upsert(Caller::Agent, input)
            .expect_err("refused");
        assert_eq!(error.reason(), Some(reason::DEFINITION), "{component}");
    }
    assert_eq!(surface_count(dir.path()), 0);
}

/// E03-REQ-06, INV-3: a person's click on a graph surface's `NodeRef` is an
/// ordinary action (`node_focused`, the node link as its bound context)
/// the agent reads back with its token.
#[test]
fn a_graph_surface_takes_the_persons_node_focused_action() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let created = store
        .surface_upsert(Caller::Agent, graph_upsert("finder_help", None))
        .expect("created");
    let token = created.owner_token.expect("a token");
    let mut click = emit("finder_help", &ulid(1));
    click.source_component_id = "walk".to_owned();
    click.event = "node_focused".to_owned();
    click.context = object(json!({"node": HARBOR_WALK}));
    store.action_emit(click).expect("the person's click");
    let polled = store
        .action_poll(
            Caller::Agent,
            ActionPollInput {
                surface_id: "finder_help".to_owned(),
                owner_token: Some(token),
                cursor: None,
                limit: None,
            },
        )
        .expect("polled");
    assert_eq!(polled.actions.len(), 1);
    assert_eq!(polled.actions[0].event, "node_focused");
    assert_eq!(polled.actions[0].source_component_id, "walk");
    assert_eq!(
        polled.actions[0].context,
        object(json!({"node": HARBOR_WALK}))
    );
}

/// A live surface re-upserted under another catalog id (v1 to graph, and
/// back) is drawn whole: `createSurface` naming the new catalog, its
/// components and `/state`, over the same document (its state kept).
#[test]
fn a_surface_that_changes_catalog_is_drawn_whole() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let mut first = upsert("moving");
    first.state = Some(object(json!({"title": "kept"})));
    let created = store.surface_upsert(Caller::Agent, first).expect("created");
    let token = created.owner_token.expect("a token");
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    drain(&mut rx);
    for catalog in [
        keeper_a2ui_api::GRAPH_CATALOG_ID,
        keeper_a2ui_api::CATALOG_ID,
    ] {
        let mut input = if catalog == keeper_a2ui_api::CATALOG_ID {
            upsert("moving")
        } else {
            graph_upsert("moving", None)
        };
        input.owner_token = Some(token.clone());
        store
            .surface_upsert(Caller::Agent, input.clone())
            .expect("moved");
        let batches = drain(&mut rx);
        assert_eq!(batches.len(), 1, "{catalog}");
        assert_eq!(
            batches[0].messages,
            vec![
                A2uiMessage::create_surface("moving", catalog),
                A2uiMessage::update_components("moving", input.components.clone()),
                A2uiMessage::update_data_model("moving", "/state", json!({"title": "kept"})),
            ],
            "{catalog}"
        );
    }
    // The same catalog again: the components alone.
    let mut same = upsert("moving");
    same.owner_token = Some(token);
    store.surface_upsert(Caller::Agent, same).expect("same");
    let batches = drain(&mut rx);
    assert!(batches[0]
        .messages
        .iter()
        .all(|message| matches!(message, A2uiMessage::UpdateComponents { .. })));
}
