//! Saved states of a panel (D-125) against a real `a2ui.db`: what is saved
//! comes back equal and beside, a changed, damaged, newer or too large file
//! each has its own answer, no live panel gives way, and nobody acts on a
//! restored one. `syncular/a2ui-saved.vectors.json` is reproduced here whole.

use std::collections::BTreeSet;
use std::path::Path;

use keeper_a2ui_api::op::{
    ActionEmitInput, StateCheckInput, StateCheckOutput, StateGetInput, StatePatch, StatePatchInput,
    StateWatchInput, SurfaceInput, SurfaceRestoreInput, SurfaceRestoreOutput, ValueChange,
};
use keeper_a2ui_api::saved::SavedPanel;
use keeper_a2ui_api::{reason, A2uiBatchVm, A2uiMessage, LIMITS};
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use super::{graph_upsert, object, open, upsert, ManualClock, FINDER_SLOT, T0};
use crate::{A2uiError, Caller, Store, Watch};

const VECTORS: &str = include_str!("../../../../../syncular/a2ui-saved.vectors.json");

fn surface(id: &str, token: Option<&str>) -> SurfaceInput {
    SurfaceInput {
        surface_id: id.to_owned(),
        owner_token: token.map(str::to_owned),
    }
}

fn export(store: &Store, id: &str) -> String {
    store
        .state_export(Caller::Person, surface(id, None).into())
        .expect("exported")
        .text
}

fn check(store: &Store, text: &str) -> StateCheckOutput {
    store
        .state_check(&StateCheckInput {
            text: Some(text.to_owned()),
            kept_id: None,
        })
        .expect("an answer")
}

fn restore(store: &Store, text: &str) -> Result<SurfaceRestoreOutput, A2uiError> {
    store.surface_restore(&SurfaceRestoreInput {
        text: Some(text.to_owned()),
        ..SurfaceRestoreInput::default()
    })
}

fn set(id: &str, token: Option<&str>, path: &str, value: Value) -> StatePatchInput {
    StatePatchInput {
        surface_id: id.to_owned(),
        owner_token: token.map(str::to_owned),
        patches: vec![StatePatch {
            path: path.to_owned(),
            value,
        }],
    }
}

fn state(store: &Store, id: &str) -> Value {
    store
        .state_get(
            Caller::Person,
            StateGetInput {
                surface_id: id.to_owned(),
                owner_token: None,
                path: None,
            },
        )
        .expect("held")
        .value
}

fn watch(store: &Store) -> Watch {
    store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch")
}

fn drain(rx: &mut Watch) -> Vec<A2uiBatchVm> {
    let mut out = Vec::new();
    while let Ok(batch) = rx.try_recv() {
        out.push(batch);
    }
    out
}

fn is_delete(batch: &A2uiBatchVm) -> bool {
    matches!(batch.messages[..], [A2uiMessage::DeleteSurface { .. }])
}

fn click(id: &str) -> ActionEmitInput {
    ActionEmitInput {
        surface_id: id.to_owned(),
        action_id: "01J00000000000000000000001".to_owned(),
        source_component_id: "send".to_owned(),
        event: "send".to_owned(),
        context: Map::new(),
        turn: None,
    }
}

fn db(dir: &Path) -> Connection {
    Connection::open(dir.join("a2ui/a2ui.db")).expect("the database")
}

/// What `a2ui.db` holds of `id`: its panel's id, the restored mark, an
/// agent's mark and whether anybody has a token of it.
fn row(dir: &Path, id: &str) -> (String, bool, bool, bool) {
    db(dir)
        .query_row(
            "SELECT panel_id, restored, wire_authored, owner_token_sha256 IS NOT NULL \
             FROM surface WHERE surface_id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("a row")
}

fn live(dir: &Path) -> BTreeSet<String> {
    let conn = db(dir);
    let mut rows = conn
        .prepare("SELECT surface_id FROM surface WHERE definition IS NOT NULL")
        .expect("a query");
    let ids = rows
        .query_map([], |r| r.get(0))
        .expect("rows")
        .collect::<Result<_, _>>();
    ids.expect("ids")
}

/// A panel whose `/state` passed a batch's 64 KB by an agent's patches, with
/// values JSON or a CRDT could lose. Its id, its token and its state.
fn grown(store: &Store) -> (&'static str, String, Value) {
    let created = store
        .surface_upsert(Caller::Agent, upsert("orders"))
        .expect("drawn");
    let token = created.owner_token.expect("a token");
    let odd = json!({
        "sum": 0.1 + 0.2, "third": 1.0 / 3.0, "whole": 2.0, "small": 5e-324,
        "largest": 1.797_693_134_862_315_7e308, "count": i64::MIN, "below": -0.0,
        // Ordinary shares, each of which `serde_json` would read back changed
        // in its last digit without `float_roundtrip`.
        "shares": [2.0 / 13.0, 12.0 / 13.0, 23.0 / 49.0],
        "list": [1, null, [], {}, "żółw\n\"\u{1}"], "": "no name", "a/b~c": true,
    });
    let mut parts = vec![("/state/odd".to_owned(), odd)];
    for n in 0..12 {
        parts.push((format!("/state/part{n}"), json!("ż".repeat(4_000))));
    }
    for (path, value) in parts {
        store
            .state_patch(Caller::Agent, set("orders", Some(&token), &path, value))
            .expect("patched");
    }
    let state = state(store, "orders");
    assert!(state.to_string().len() > usize::try_from(LIMITS.batch_max_bytes).expect("n"));
    ("orders", token, state)
}

/// The story's first line: a state over a batch's 64 KB is saved, the store
/// emptied, and the panel restored beside with equal values, as a panel of
/// its own that nobody holds a token of.
#[test]
fn a_state_over_a_batchs_bound_comes_back_equal() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let (id, token, was) = grown(&store);
    let components = store
        .state_snapshot(Caller::Person, surface(id, None))
        .expect("held")
        .components;
    let text = export(&store, id);
    assert!(text.lines().count() > 20, "in readable lines");
    assert!(!text.contains(&token), "no token");
    let panel_id = row(dir.path(), id).0;
    store
        .surface_delete(Caller::Agent, surface(id, Some(&token)))
        .expect("emptied");
    assert!(live(dir.path()).is_empty());

    let checked = check(&store, &text);
    assert_eq!((checked.drawable, checked.changed), (true, false));
    assert!(checked.now.is_empty());
    let mut rx = watch(&store);
    let restored = restore(&store, &text).expect("restored");
    assert!(!restored.changed);
    assert_ne!(restored.surface_id, id, "an id of keeper's own");
    let answer = serde_json::to_value(&restored).expect("JSON");
    assert!(answer.get("owner_token").is_none(), "{answer}");

    let drawn = drain(&mut rx);
    let [batch] = &drawn[..] else {
        panic!("{drawn:?}");
    };
    assert_eq!(
        (batch.restored, &batch.title, batch.messages.len()),
        (Some(true), &Some("Orders".to_owned()), 3)
    );
    let held = (panel_id, true, true, false);
    let mut store = store;
    for reopened in [false, true] {
        if reopened {
            drop(store);
            store = open(dir.path(), &clock);
            let opening = drain(&mut watch(&store));
            assert_eq!(opening[0].restored, Some(true), "after a restart too");
        }
        let now = store
            .state_snapshot(Caller::Person, surface(&restored.surface_id, None))
            .expect("live");
        assert_eq!(Value::Object(now.state), was, "reopened {reopened}");
        assert_eq!(now.components, components);
        assert_eq!(now.title.as_deref(), Some("Orders"));
        assert_eq!(row(dir.path(), &restored.surface_id), held);
    }
    // Saved again, it says the same but for the time.
    clock.advance(1_000);
    let again: SavedPanel =
        serde_json::from_str(&export(&store, &restored.surface_id)).expect("a file");
    let first: SavedPanel = serde_json::from_str(&text).expect("a file");
    assert_eq!(again.saved_at_ms, first.saved_at_ms + 1_000);
    assert_ne!(again.digest, first.digest);
    assert_eq!(
        SavedPanel {
            saved_at_ms: first.saved_at_ms,
            digest: first.digest.clone(),
            ..again
        },
        first
    );
}

/// INV-4, INV-5: a file holds the panel and nothing of who may reach it, of
/// what the person did on it, or of its counters here. An agent gets it with
/// the panel's token alone, as it gets the snapshot.
#[test]
fn a_file_holds_no_token_no_action_and_nothing_typed() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let token = store
        .surface_upsert(Caller::Agent, upsert("orders"))
        .expect("drawn")
        .owner_token
        .expect("a token");
    let mut done = click("orders");
    done.context = object(json!({"answer": "a word of the person's"}));
    store.action_emit(done).expect("a click");
    let text = export(&store, "orders");
    let held: String = db(dir.path())
        .query_row("SELECT owner_token_sha256 FROM surface", [], |r| r.get(0))
        .expect("a hash");
    for word in [
        token.as_str(),
        held.as_str(),
        "a word of the person's",
        "01J0000000",
        "owner_token",
        "surface_id",
        "orders",
        "revision",
        "typed",
        "origin",
    ] {
        assert!(!text.contains(word), "{word} in {text}");
    }

    let asked =
        |token: Option<&str>| store.state_export(Caller::Agent, surface("orders", token).into());
    assert_eq!(asked(Some(&token)).expect("its own").text, text);
    let nobody = store
        .state_export(Caller::Agent, surface("nobody", None).into())
        .expect_err("unknown");
    for wrong in [None, Some("not-the-token")] {
        assert_eq!(asked(wrong).expect_err("not its own"), nobody);
    }
    store
        .surface_delete(Caller::Person, surface("orders", None))
        .expect("dismissed");
    assert_eq!(asked(Some(&token)).expect_err("dismissed"), nobody);
}

/// A bound of `limits.json`, as the vectors write one.
fn bound(value: &Value) -> usize {
    let limit = value["limit"].as_str().and_then(|key| LIMITS.get(key));
    let total = i64::try_from(limit.expect("a bound")).expect("n")
        + value["plus"].as_i64().expect("a plus");
    usize::try_from(total).expect("n")
}

/// A case's text, as the file's `about` says how to make it.
fn text_of(case: &Value, base: &Value) -> String {
    if let Some(text) = case.get("text") {
        return text.as_str().expect("a text").to_owned();
    }
    let mut file = object(base.clone());
    for (member, value) in case
        .get("with")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        file.insert(member.clone(), value.clone());
    }
    for member in case
        .get("without")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let member = member.as_str().expect("a member");
        assert!(file.remove(member).is_some(), "{member}");
    }
    if case.get("seal") == Some(&Value::Bool(true)) {
        file.insert("digest".to_owned(), json!(sha256_of(&file)));
    }
    let mut text = Value::Object(file).to_string();
    if case.get("bom") == Some(&Value::Bool(true)) {
        text.insert(0, '\u{feff}');
    }
    if let Some(pad) = case.get("pad") {
        let to = bound(pad);
        text.push_str(&" ".repeat(to.checked_sub(text.len()).expect("room")));
    }
    text
}

/// The digest as `syncular/README.md` says it, not as the store computes it.
fn sha256_of(file: &Map<String, Value>) -> String {
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    fn sorted(value: &Value) -> String {
        match value {
            Value::Object(map) => {
                let ordered: BTreeMap<&String, String> =
                    map.iter().map(|(k, v)| (k, sorted(v))).collect();
                let members: Vec<String> = ordered
                    .into_iter()
                    .map(|(k, v)| format!("{}:{v}", json!(k)))
                    .collect();
                format!("{{{}}}", members.join(","))
            }
            Value::Array(items) => {
                let items: Vec<String> = items.iter().map(sorted).collect();
                format!("[{}]", items.join(","))
            }
            scalar => scalar.to_string(),
        }
    }
    let mut rest = file.clone();
    rest.remove("digest");
    hex::encode(Sha256::digest(sorted(&Value::Object(rest)).as_bytes()))
}

/// `file` as whoever can write it makes it pass for keeper's: its digest anew.
pub(super) fn sealed_as_keeper_does(mut file: Map<String, Value>) -> String {
    file.insert("digest".to_owned(), json!(sha256_of(&file)));
    Value::Object(file).to_string()
}

/// Every case of the shared vectors: the check's answer, and the restore that
/// draws exactly what the check calls drawable and changes nothing otherwise.
#[test]
fn every_saved_vector_is_answered_as_it_says() {
    let vectors: Value = serde_json::from_str(VECTORS).expect("the vectors");
    let base = &vectors["base"];
    assert_eq!(
        base["digest"],
        json!(sha256_of(&object(base.clone()))),
        "the base is as keeper writes it"
    );
    let mut reasons = BTreeSet::new();
    let mut whys = BTreeSet::new();
    let cases = vectors["cases"].as_array().expect("cases");
    for case in cases {
        let why = case["why"].as_str().expect("why");
        assert!(whys.insert(why), "{why} twice");
        let text = text_of(case, base);
        let dir = tempfile::tempdir().expect("dir");
        let store = open(dir.path(), &ManualClock::at(T0));
        let said = check(&store, &text);
        let answer = &case["answer"];
        assert_eq!(json!(said.drawable), answer["drawable"], "{why}: {said:?}");
        assert_eq!(said.reason.as_deref(), answer["reason"].as_str(), "{why}");
        assert_eq!(json!(said.changed), answer["changed"], "{why}");
        let said_whole = serde_json::to_value(&said).expect("JSON");
        let tags = said_whole.pointer("/saved/tags").cloned();
        assert_eq!(tags.unwrap_or_default(), answer["tags"], "{why}");
        if let Some(told) = answer.get("origin") {
            let saved = said.saved.as_ref().expect("read");
            assert_eq!(json!(saved.origin), *told, "{why}");
        }
        match restore(&store, &text) {
            Ok(drawn) => {
                assert!(said.drawable, "{why}");
                assert_eq!(drawn.changed, said.changed, "{why}");
                assert_eq!(live(dir.path()), BTreeSet::from([drawn.surface_id]));
            }
            Err(refused) => {
                assert_eq!(refused.reason(), said.reason.as_deref(), "{why}");
                assert!(live(dir.path()).is_empty(), "{why}");
                reasons.extend(refused.reason());
            }
        }
    }
    // Damaged, too large and newer are three answers.
    for expected in [
        reason::SAVED_DAMAGED,
        reason::SAVED_BYTES,
        reason::SAVED_NEWER,
        reason::NOT_IN_CATALOG,
    ] {
        assert!(reasons.contains(expected), "{expected}");
    }
    assert!(cases.len() >= 30, "{}", cases.len());
}

/// What is wrong with a file is told with what is in it, wherever that could
/// be read: a newer or an unknown one still opens to be read.
#[test]
fn a_file_that_is_not_drawn_can_still_be_read() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let vectors: Value = serde_json::from_str(VECTORS).expect("the vectors");
    let read = |with: Value| {
        let mut file = object(vectors["base"].clone());
        file.extend(object(with));
        check(&store, &Value::Object(file).to_string())
    };
    for with in [
        json!({"format": 7}),
        json!({"pinned": true}),
        json!({"catalog_id": "keeper:a2ui/v9"}),
        json!({"catalog_id": "harbour:boats/v1"}),
        json!({"components": [{"id": "root", "component": "Image"}]}),
    ] {
        let said = read(with.clone());
        assert!(!said.drawable && said.reason.is_some(), "{with}");
        let saved = said.saved.expect("still read");
        assert_eq!(saved.state["title"], "Ferry at seven", "{with}");
    }
    assert!(read(json!({"state": 5})).saved.is_none());
}

/// The restored state's bound is `a2uiStateMaxBytes`, not a batch's; what is
/// past it, a definition past a batch's bytes, too many components and too
/// many rows for a template are refused, each with the reason a drawing has.
#[test]
fn a_saved_state_keeps_the_bounds_of_a_drawn_one() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let vectors: Value = serde_json::from_str(VECTORS).expect("the vectors");
    let n = |bound: u64| usize::try_from(bound).expect("n");
    let file = |with: Value| {
        let mut file = object(vectors["base"].clone());
        file.extend(object(with));
        Value::Object(file).to_string()
    };
    let words = |bytes: usize| {
        // `{"rows":["x…","x…"]}`, exactly `bytes` long.
        let long = n(LIMITS.string_max_bytes) - 8;
        let mut rows = vec!["x".repeat(long); (bytes - 11) / (long + 3)];
        let left = bytes - json!({ "rows": rows }).to_string().len();
        if left > 3 {
            rows.push("x".repeat(left - 3));
        }
        let state = json!({ "rows": rows });
        assert_eq!(state.to_string().len(), bytes);
        state
    };
    let full = file(json!({"state": words(n(LIMITS.state_max_bytes))}));
    assert!(restore(&store, &full).is_ok());
    let filler = |count: usize, text: &str| -> Value {
        let mut all = vec![json!({"id": "root", "component": "Column", "children": []})];
        all.extend(
            (1..count).map(|i| json!({"id": format!("t{i}"), "component": "Text", "text": text})),
        );
        Value::Array(all)
    };
    let template = json!([
        {"id": "root", "component": "List",
         "children": {"componentId": "row", "path": "/state/rows"}},
        {"id": "row", "component": "Text", "text": {"@path": "label"}},
    ]);
    let rows = vec![json!({"label": "a"}); n(LIMITS.template_max_items) + 1];
    let before = live(dir.path());
    for (with, reason) in [
        (
            json!({"state": words(n(LIMITS.state_max_bytes) + 1)}),
            reason::STATE_BYTES,
        ),
        (
            json!({"components": filler(100, &"y".repeat(700))}),
            reason::BATCH_BYTES,
        ),
        (
            json!({"components": filler(n(LIMITS.max_components) + 1, "y")}),
            reason::COMPONENTS,
        ),
        (
            json!({"state": {"a": "z".repeat(n(LIMITS.string_max_bytes) + 1)}}),
            reason::STRING_LENGTH,
        ),
        (
            json!({"title": "z".repeat(n(LIMITS.string_max_bytes) + 1)}),
            reason::STRING_LENGTH,
        ),
        (
            json!({"components": template, "state": {"rows": rows}}),
            reason::TEMPLATE_ITEMS,
        ),
    ] {
        let text = file(with);
        let refused = restore(&store, &text).expect_err(reason);
        assert_eq!(refused.reason(), Some(reason), "{}", refused.message());
        assert_eq!(check(&store, &text).reason.as_deref(), Some(reason));
    }
    assert_eq!(live(dir.path()), before, "nothing was drawn");
}

/// A member given twice counts as it is given last, for the drawing and for the
/// digest alike.
#[test]
fn the_last_of_two_members_of_one_name_counts() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let vectors: Value = serde_json::from_str(VECTORS).expect("the vectors");
    let text = vectors["base"].to_string();
    let twice = text.replacen('{', "{\"title\": \"Another trip\", ", 1);
    let said = check(&store, &twice);
    assert_eq!((said.drawable, said.changed), (true, false));
    let title = said.saved.and_then(|saved| saved.title);
    assert_eq!(title.as_deref(), Some("Harbour trip"));
}

/// Components of `catalog_id` whose stored definition, with `digest` where one
/// is recorded, is exactly `bytes` long.
fn components_filling(
    bytes: usize,
    catalog_id: &str,
    digest: Option<&str>,
) -> Vec<Map<String, Value>> {
    let stored = |components: &[Map<String, Value>]| {
        let mut definition = json!({"catalog_id": catalog_id, "components": components});
        if let Some(digest) = digest {
            definition["catalog_digest"] = json!(digest);
        }
        definition.to_string().len()
    };
    let text = |n: usize, length: usize| {
        object(json!({"id": format!("t{n}"), "component": "Text", "text": "y".repeat(length)}))
    };
    let mut components = vec![object(
        json!({"id": "root", "component": "Column", "children": []}),
    )];
    components.extend((0..7).map(|n| text(n, 8_000)));
    components.push(text(7, 0));
    let left = bytes - stored(&components);
    components.pop();
    components.push(text(7, left.min(8_000)));
    if left > 8_000 {
        components.push(text(8, 0));
        let left = bytes - stored(&components);
        components.pop();
        components.push(text(8, left));
    }
    assert_eq!(stored(&components), bytes);
    components
}

fn graph_digest() -> String {
    keeper_a2ui_api::Catalog::graph_v1()
        .expect("the graph catalog")
        .digest
}

/// A definition is held against `a2uiBatchMaxBytes` as it is stored, for as it is
/// stored it is read again: a graph one grows by its digest. What is accepted at
/// the bound opens again; one byte more is refused, not evicted at the next start.
#[test]
fn an_accepted_definition_opens_again() {
    let bound = usize::try_from(LIMITS.batch_max_bytes).expect("n");
    let graph = keeper_a2ui_api::GRAPH_CATALOG_ID;
    for (over, accepted) in [(0, true), (1, false)] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        let mut input = upsert("edge");
        input.title = None;
        input.catalog_id = graph.to_owned();
        input.components = components_filling(bound + over, graph, Some(&graph_digest()));
        let sent = serde_json::to_string(&input).expect("JSON").len();
        assert!(sent <= bound, "the input itself is within a batch: {sent}");
        let drawn = store.surface_upsert(Caller::Agent, input);
        let refused = drawn.err().and_then(|error| error.reason());
        assert_eq!(
            refused,
            (!accepted).then_some(reason::BATCH_BYTES),
            "{over}"
        );
        drop(store);
        let store = open(dir.path(), &clock);
        let opened = store.state_snapshot(Caller::Person, surface("edge", None));
        assert_eq!(opened.is_ok(), accepted, "{over}");
    }
}

/// The same for a saved state, in the check and in restoring alike: a file is
/// held against the bound as its definition will be stored. One that is larger
/// only by its slot and the baseline's digest, which are not stored, is drawn;
/// one that says no digest grows by it.
#[test]
fn a_saved_definition_is_bound_as_it_will_be_stored() {
    let bound = usize::try_from(LIMITS.batch_max_bytes).expect("n");
    let vectors: Value = serde_json::from_str(VECTORS).expect("the vectors");
    let v1 = keeper_a2ui_api::CATALOG_ID;
    let graph = keeper_a2ui_api::GRAPH_CATALOG_ID;
    for (over, accepted) in [(0, true), (1, false)] {
        for (catalog_id, stored_digest) in [(v1, None), (graph, Some(graph_digest()))] {
            let at = format!("{catalog_id} at the bound + {over}");
            let mut file = object(vectors["base"].clone());
            let components = components_filling(bound + over, catalog_id, stored_digest.as_deref());
            file.insert("components".to_owned(), json!(components));
            file.insert("catalog_id".to_owned(), json!(catalog_id));
            if catalog_id == v1 {
                file.insert("slot".to_owned(), json!(FINDER_SLOT));
            } else {
                file.remove("catalog_digest");
            }
            let text = Value::Object(file).to_string();
            let dir = tempfile::tempdir().expect("dir");
            let clock = ManualClock::at(T0);
            let store = open(dir.path(), &clock);
            let why = (!accepted).then_some(reason::BATCH_BYTES);
            assert_eq!(check(&store, &text).reason.as_deref(), why, "{at}");
            let restored = restore(&store, &text);
            assert_eq!(
                restored.as_ref().err().and_then(A2uiError::reason),
                why,
                "{at}"
            );
            drop(store);
            let store = open(dir.path(), &clock);
            assert_eq!(live(dir.path()).len(), usize::from(accepted), "{at}");
            if let Ok(drawn) = restored {
                let now = store.state_snapshot(Caller::Person, surface(&drawn.surface_id, None));
                assert_eq!(now.expect("open again").components, components, "{at}");
            }
        }
    }
}

/// A file never passes its bound: one whose readable lines would is written
/// without them, and is read all the same.
#[test]
fn a_large_state_is_written_without_lines() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("drawn");
    // Small values far down: each takes a line of its own, mostly spaces.
    let list = Value::Array(vec![json!(7); 30_000]);
    let deep = (0..40).fold(list, |inner, _| json!({ "a": inner }));
    store
        .state_patch(Caller::Person, set("orders", None, "/state/deep", deep))
        .expect("patched");
    let bound = usize::try_from(LIMITS.kept_file_max_bytes).expect("n");
    let text = export(&store, "orders");
    let pretty =
        serde_json::to_string_pretty(&object(serde_json::from_str(&text).expect("an object")));
    assert!(
        pretty.expect("JSON").len() > bound,
        "it would not have fitted"
    );
    assert!(text.len() <= bound);
    assert_eq!(text.lines().count(), 1);
    let drawn = restore(&store, &text).expect("restored");
    assert_eq!(state(&store, &drawn.surface_id), state(&store, "orders"));
}

/// A state deeper than a file's reader takes is not saved as a file that
/// nobody could restore.
#[test]
fn a_state_too_deep_to_be_read_is_not_saved() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("drawn");
    let deep = |levels: usize| (0..levels).fold(json!(1), |inner, _| json!({ "a": inner }));
    store
        .state_patch(Caller::Person, set("orders", None, "/state/a", deep(100)))
        .expect("patched");
    assert!(check(&store, &export(&store, "orders")).drawable);
    let inside = format!("/state{}", "/a".repeat(60));
    store
        .state_patch(Caller::Person, set("orders", None, &inside, deep(100)))
        .expect("patched deeper than any one input");
    let refused = store
        .state_export(Caller::Person, surface("orders", None).into())
        .expect_err("nobody could read it");
    assert_eq!(refused.reason(), Some(reason::JSON_DEPTH));
}

/// With sixteen live panels none gives way, however long it has rested. A
/// dismissed one does, at once, and only as many as are needed.
#[test]
fn no_live_panel_gives_way_to_a_restored_one() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let max = usize::try_from(LIMITS.max_surfaces).expect("n");
    let ids: Vec<String> = (0..max).map(|n| format!("panel{n:02}")).collect();
    for id in &ids {
        store
            .surface_upsert(Caller::Agent, upsert(id))
            .expect("drawn");
        clock.advance(1);
    }
    let text = export(&store, &ids[0]);
    clock.advance(LIMITS.surface_idle_ttl_ms * 10);
    let refused = restore(&store, &text).expect_err("sixteen are live");
    assert_eq!(refused.reason(), Some(reason::SURFACE_LIMIT));
    assert_eq!(live(dir.path()), ids.iter().cloned().collect(), "all there");
    assert!(check(&store, &text).drawable, "the file is not to blame");

    for id in [&ids[7], &ids[3]] {
        store
            .surface_delete(Caller::Person, surface(id, None))
            .expect("dismissed");
        clock.advance(1);
    }
    let mut rx = watch(&store);
    drain(&mut rx);
    let first = restore(&store, &text).expect("in the place of a dismissed one");
    let said = drain(&mut rx);
    let gone: Vec<&str> = said
        .iter()
        .filter(|batch| is_delete(batch))
        .map(|batch| batch.surface_id.as_str())
        .collect();
    assert_eq!(gone, [ids[7].as_str()], "the longest dismissed alone");
    let second = restore(&store, &text).expect("in the place of the other");
    let third = restore(&store, &text).expect_err("sixteen are live again");
    assert_eq!(third.reason(), Some(reason::SURFACE_LIMIT));
    let mut expected: BTreeSet<String> = ids.iter().cloned().collect();
    expected.remove(&ids[3]);
    expected.remove(&ids[7]);
    expected.extend([first.surface_id.clone(), second.surface_id.clone()]);
    assert_eq!(live(dir.path()), expected);
    let panel = row(dir.path(), &ids[0]).0;
    for copy in [&first.surface_id, &second.surface_id] {
        assert_eq!(row(dir.path(), copy).0, panel, "copies of one panel");
    }
}

/// A panel nobody holds a token of leaves nothing to be polled, so dismissing it
/// takes it away at once: a person who looks back fifteen times fills no store,
/// and an agent's next panel is taken. A panel with a token stays dismissed, for
/// its agent to hear of it.
#[test]
fn a_dismissed_copy_holds_no_place() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = store
        .surface_upsert(Caller::Agent, upsert("orders"))
        .expect("drawn")
        .owner_token;
    let text = export(&store, "orders");
    let held = || -> i64 {
        db(dir.path())
            .query_row("SELECT COUNT(*) FROM surface", [], |r| r.get(0))
            .expect("count")
    };
    let mut rx = watch(&store);
    drain(&mut rx);
    for n in 0..15 {
        let copy = restore(&store, &text).expect("restored");
        store
            .surface_delete(Caller::Person, surface(&copy.surface_id, None))
            .expect("dismissed");
        let said = drain(&mut rx);
        let [_, gone] = &said[..] else {
            panic!("drawn and gone: {said:?}");
        };
        assert!(is_delete(gone) && gone.revision == copy.revision + 1);
        assert_eq!(held(), 1, "{n}: only the first is left");
        let again = store.surface_delete(Caller::Person, surface(&copy.surface_id, None));
        let unknown = again.expect_err("gone").reason();
        assert_eq!(unknown, Some(reason::UNKNOWN_SURFACE));
    }
    store
        .surface_upsert(Caller::Agent, upsert("next"))
        .expect("an agent's new panel is taken");

    store
        .surface_delete(Caller::Person, surface("orders", None))
        .expect("dismissed");
    assert_eq!(held(), 2, "one with a token stays");
    let heard = store.action_poll(
        Caller::Agent,
        keeper_a2ui_api::op::ActionPollInput {
            surface_id: "orders".to_owned(),
            owner_token: token,
            cursor: None,
            limit: None,
        },
    );
    assert_eq!(heard.expect("polled").actions.len(), 1);
}

/// A restore whose commit fails draws nothing and takes nobody's place.
#[test]
fn a_restore_that_cannot_be_kept_changes_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("drawn");
    let text = export(&store, "orders");
    db(dir.path())
        .execute_batch(
            "CREATE TRIGGER no_snapshot BEFORE INSERT ON snapshot \
             BEGIN SELECT RAISE(ABORT, 'full'); END;",
        )
        .expect("a trigger");
    let mut rx = watch(&store);
    drain(&mut rx);
    let refused = restore(&store, &text).expect_err("not kept");
    assert_eq!(refused.reason(), None, "a failure, not a refusal");
    assert!(drain(&mut rx).is_empty());
    assert_eq!(live(dir.path()), BTreeSet::from(["orders".to_owned()]));
}

/// A click on a restored panel is refused with a reason of its own, and no
/// action is kept; no agent reaches it, with no token, with the first panel's
/// or by drawing over it. The person may still use and dismiss it.
#[test]
fn nobody_listens_to_a_restored_panel() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let token = store
        .surface_upsert(Caller::Agent, upsert("orders"))
        .expect("drawn")
        .owner_token
        .expect("a token");
    let copy = restore(&store, &export(&store, "orders"))
        .expect("restored")
        .surface_id;
    let refused = store.action_emit(click(&copy)).expect_err("a click");
    assert_eq!(refused.reason(), Some(reason::RESTORED));
    let actions: i64 = db(dir.path())
        .query_row("SELECT COUNT(*) FROM action", [], |r| r.get(0))
        .expect("count");
    assert_eq!(actions, 0);
    store.action_emit(click("orders")).expect("the first hears");

    for token in [None, Some(token.as_str())] {
        let unknown = Err(Some(reason::UNKNOWN_SURFACE));
        let patched = store.state_patch(Caller::Agent, set(&copy, token, "/state/x", json!(1)));
        assert_eq!(patched.map(|_| ()).map_err(|e| e.reason()), unknown);
        let mut over = upsert(&copy);
        over.owner_token = token.map(str::to_owned);
        let drawn = store.surface_upsert(Caller::Agent, over);
        assert_eq!(drawn.map(|_| ()).map_err(|e| e.reason()), unknown);
        let read = store.state_export(Caller::Agent, surface(&copy, token).into());
        assert_eq!(read.map(|_| ()).map_err(|e| e.reason()), unknown);
    }
    let mut rx = watch(&store);
    drain(&mut rx);
    store
        .state_patch(Caller::Person, set(&copy, None, "/state/x", json!(1)))
        .expect("the person's own");
    assert_eq!(drain(&mut rx)[0].restored, None, "a state batch says none");
    store
        .surface_upsert(Caller::Person, upsert(&copy))
        .expect("the person's own");
    assert_eq!(drain(&mut rx)[0].restored, Some(true));
    let still = store.action_emit(click(&copy)).expect_err("a click");
    assert_eq!(still.reason(), Some(reason::RESTORED));
    store
        .surface_delete(Caller::Person, surface(&copy, None))
        .expect("dismissed");
}

/// A slot shows one panel, so a copy beside has none; its file still says
/// where the first one stood.
#[test]
fn a_restored_panel_stands_in_no_slot() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let slotted = graph_upsert("finder", Some(FINDER_SLOT));
    store
        .surface_upsert_declared(Caller::Person, slotted, &[FINDER_SLOT])
        .expect("drawn");
    let text = export(&store, "finder");
    let said = check(&store, &text);
    assert_eq!(
        said.saved.and_then(|saved| saved.slot).as_deref(),
        Some(FINDER_SLOT)
    );
    let mut rx = watch(&store);
    drain(&mut rx);
    let copy = restore(&store, &text).expect("restored").surface_id;
    let batch = drain(&mut rx).pop().expect("a batch");
    assert_eq!(
        (batch.surface_id.as_str(), batch.slot),
        (copy.as_str(), None)
    );
    let held: String = db(dir.path())
        .query_row(
            "SELECT definition FROM surface WHERE surface_id = ?1",
            [&copy],
            |r| r.get(0),
        )
        .expect("a definition");
    let held = object(serde_json::from_str(&held).expect("JSON"));
    let members: Vec<&str> = held.keys().map(String::as_str).collect();
    let members: BTreeSet<&str> = members.into_iter().collect();
    assert_eq!(
        members,
        BTreeSet::from(["catalog_id", "components", "catalog_digest"]),
        "nor is a panel's id ever in a definition"
    );
}

/// A panel keeps its id through every change and a dismissal, and one drawn
/// under the same surface id after a delete is another panel.
#[test]
fn a_panels_id_is_its_own() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let id = || row(dir.path(), "orders").0;
    let created = store
        .surface_upsert(Caller::Agent, upsert("orders"))
        .expect("drawn");
    let token = created.owner_token;
    let first = id();
    assert_eq!(first.len(), 32);
    let mut again = upsert("orders");
    again.owner_token.clone_from(&token);
    again.title = Some("Another title".to_owned());
    store
        .surface_upsert(Caller::Agent, again.clone())
        .expect("drawn anew");
    assert_eq!(id(), first);
    store
        .surface_delete(Caller::Person, surface("orders", None))
        .expect("dismissed");
    assert_eq!(id(), first);
    store
        .surface_upsert(Caller::Agent, again)
        .expect("drawn again");
    assert_eq!(id(), first);
    store
        .surface_delete(Caller::Agent, surface("orders", token.as_deref()))
        .expect("deleted");
    store
        .surface_upsert(Caller::Agent, upsert("orders"))
        .expect("another panel");
    assert_ne!(id(), first);
}

/// The check tells how every live panel of that id differs now: its title,
/// its drawing, and each value once.
#[test]
fn a_check_says_what_differs_now() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store
        .surface_upsert(Caller::Person, upsert("ferry"))
        .expect("another panel");
    let mut drawn = upsert("orders");
    drawn.state = Some(object(json!({
        "title": "Ferry", "seats": {"a/b": 2, "free": [1, 2, 3]}, "gone": {"x": 1, "y": {}},
    })));
    store
        .surface_upsert(Caller::Person, drawn.clone())
        .expect("drawn");
    let text = export(&store, "orders");
    let copy = restore(&store, &text).expect("restored").surface_id;
    let same = check(&store, &text).now;
    assert_eq!(same.len(), 2, "the panel and its copy: {same:?}");
    for now in &same {
        assert!(!now.title_differs && !now.drawing_differs, "{now:?}");
        assert_eq!((now.values_differ, now.values.len()), (0, 0));
        assert_eq!(now.restored, now.surface_id == copy);
    }

    drawn.title = Some("Later".to_owned());
    drawn.components.pop();
    drawn.components[0] =
        object(json!({"id": "root", "component": "Column", "children": ["heading"]}));
    drawn.state = Some(object(json!({
        "title": "Ferry", "seats": {"a/b": "two", "free": [1, 2]}, "come": [true, {}],
    })));
    store
        .surface_upsert(Caller::Person, drawn)
        .expect("drawn anew");
    let now = check(&store, &text).now;
    let now = now
        .into_iter()
        .find(|now| now.surface_id == "orders")
        .expect("the panel");
    assert!(now.title_differs && now.drawing_differs);
    let differ: Vec<(&str, ValueChange)> = now
        .values
        .iter()
        .map(|one| (one.path.as_str(), one.change))
        .collect();
    assert_eq!(
        differ,
        [
            ("/state/come/0", ValueChange::Added),
            ("/state/come/1", ValueChange::Added),
            ("/state/gone/x", ValueChange::Removed),
            ("/state/gone/y", ValueChange::Removed),
            ("/state/seats/a~1b", ValueChange::Changed),
            ("/state/seats/free/2", ValueChange::Removed),
        ]
    );
    assert_eq!(now.values_differ, 6);
}

/// What is shown now is what is live: a dismissed panel, whose row waits for its
/// agent, is not compared with, though it has the file's id.
#[test]
fn a_dismissed_panel_is_not_shown_now() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store
        .surface_upsert(Caller::Agent, upsert("orders"))
        .expect("drawn");
    let text = export(&store, "orders");
    assert_eq!(check(&store, &text).now.len(), 1);
    store
        .surface_delete(Caller::Person, surface("orders", None))
        .expect("dismissed");
    let panel = check(&store, &text).saved.expect("read").panel_id;
    assert_eq!(row(dir.path(), "orders").0, panel, "its row is there");
    assert!(check(&store, &text).now.is_empty());
}

/// `a2ui.state_export` as the window calls it.
fn exported_with(store: &Store, tags: Value) -> Result<Value, Option<&'static str>> {
    let input = json!({"surface_id": "orders", "tags": tags});
    let input = serde_json::from_value(input).expect("an input it takes");
    let text = store.state_export(Caller::Person, input);
    let text = text.map_err(|error| error.reason())?.text;
    Ok(serde_json::from_str(&text).expect("JSON"))
}

/// The person's tags stand at the top level of the file, in their canonical text
/// and each once, and count into its digest; without any the file has no such
/// member. What is no tag, or one too many, is refused.
#[test]
fn a_file_has_the_tags_the_person_gives_it() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let created = store
        .surface_upsert(Caller::Agent, upsert("orders"))
        .expect("drawn");
    let token = created.owner_token.expect("a token");
    let file = exported_with(&store, json!(["Private ", "#harbour/trip", "private"]));
    let mut file = object(file.expect("exported"));
    assert_eq!(file["tags"], json!(["private", "harbour/trip"]));
    assert_eq!(file["digest"], json!(sha256_of(&file)));
    file.insert("tags".to_owned(), json!(["harbour/trip"]));
    let text = Value::Object(file).to_string();
    assert!(check(&store, &text).changed, "a tag taken out by hand");
    for none in [json!([]), Value::Null] {
        let file = exported_with(&store, none).expect("exported");
        assert_eq!(file.get("tags"), None);
    }
    let many: Vec<String> = (0..17).map(|n| format!("tag{n}")).collect();
    for wrong in [json!(["#---"]), json!([""]), json!(["a/b/c"]), json!(many)] {
        let refused = exported_with(&store, wrong.clone());
        assert_eq!(refused, Err(Some("a2ui_tags")), "{wrong}");
    }
    // An agent calling the store directly cannot name tags either.
    let agent_tagged = serde_json::from_value(json!({
        "surface_id": "orders",
        "owner_token": token,
        "tags": ["private"],
    }))
    .expect("an input it takes");
    let refused = store
        .state_export(Caller::Agent, agent_tagged)
        .expect_err("only the person names tags");
    assert_eq!(refused.reason(), Some(reason::TAGS));
}

/// Tags are the file's: a panel restored from it has none, and saying nothing of
/// them gives a file without.
#[test]
fn a_restored_panel_has_no_tags() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store
        .surface_upsert(Caller::Agent, upsert("orders"))
        .expect("drawn");
    let file = exported_with(&store, json!(["private"])).expect("exported");
    let copy = restore(&store, &file.to_string()).expect("restored");
    let again: Value = serde_json::from_str(&export(&store, &copy.surface_id)).expect("JSON");
    assert_eq!(again.get("tags"), None);
    assert_eq!(again["panel_id"], file["panel_id"]);
}

/// HIGH 4: saved `/state` values that Loro cannot represent losslessly
/// (`u64 > i64::MAX` such as `9223372036854775809`, or object members with
/// value `null`) are refused consistently by both `state_check` and
/// `surface_restore`, while lossless boundary values round-trip unchanged.
#[test]
fn saved_values_that_cannot_round_trip_unchanged_are_refused() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let vectors: Value = serde_json::from_str(VECTORS).expect("the vectors");
    let make_file = |state_json: &str| {
        let mut file = object(vectors["base"].clone());
        let state: Value = serde_json::from_str(state_json).expect("valid JSON state");
        file.insert("state".to_owned(), state);
        file.insert("digest".to_owned(), json!(sha256_of(&file)));
        Value::Object(file).to_string()
    };

    for (label, state_json) in [
        (
            "u64 > i64::MAX top-level",
            r#"{"big": 9223372036854775809}"#,
        ),
        ("2^63 exact boundary", r#"{"big": 9223372036854775808}"#),
        ("u64::MAX", r#"{"big": 18446744073709551615}"#),
        (
            "u64 > i64::MAX nested object",
            r#"{"a": {"big": 9223372036854775809}}"#,
        ),
        (
            "u64 > i64::MAX in array",
            r#"{"arr": [1, 9223372036854775809]}"#,
        ),
        ("null object member top-level", r#"{"k": null}"#),
        ("null object member nested", r#"{"a": {"k": null}}"#),
        ("null object member inside array", r#"{"a": [{"k": null}]}"#),
    ] {
        let text = make_file(state_json);
        let checked = check(&store, &text);
        assert_eq!(
            (checked.drawable, checked.reason.as_deref()),
            (false, Some(reason::SAVED_DAMAGED)),
            "state_check: {label}"
        );
        let restored = restore(&store, &text).expect_err(label);
        assert_eq!(
            restored.reason(),
            Some(reason::SAVED_DAMAGED),
            "surface_restore: {label}"
        );
    }

    // Lossless values (i64 boundaries, exact floats, -0.0, null inside arrays)
    // still check drawable and restore bit-for-bit equal.
    let valid_json = r#"{
        "max_i64": 9223372036854775807,
        "min_i64": -9223372036854775808,
        "neg_zero": -0.0,
        "float": 0.30000000000000004,
        "seats": [2, null, "window"]
    }"#;
    let valid_text = make_file(valid_json);
    let checked = check(&store, &valid_text);
    assert_eq!((checked.drawable, checked.reason), (true, None));
    let drawn = restore(&store, &valid_text).expect("valid restores");
    let expected: Value = serde_json::from_str(valid_json).expect("expected");
    assert_eq!(state(&store, &drawn.surface_id), expected);
}

/// LOW 8: explicit `"tags": null` is not a list and is refused as
/// `a2ui_saved_damaged` by both `state_check` and `surface_restore`.
#[test]
fn explicit_null_tags_is_refused_as_damaged() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let vectors: Value = serde_json::from_str(VECTORS).expect("the vectors");
    let mut file = object(vectors["base"].clone());
    file.insert("tags".to_owned(), Value::Null);
    file.insert("digest".to_owned(), json!(sha256_of(&file)));
    let text = Value::Object(file).to_string();

    let checked = check(&store, &text);
    assert_eq!(
        (checked.drawable, checked.reason.as_deref()),
        (false, Some(reason::SAVED_DAMAGED))
    );
    let refused = restore(&store, &text).expect_err("tags: null must be refused");
    assert_eq!(refused.reason(), Some(reason::SAVED_DAMAGED));
}

/// H2: bare JSON integer literals outside signed 64-bit range (such as
/// `-9223372036854775809` < `i64::MIN` and `18446744073709551617` > `u64::MAX`)
/// and overflowing floats (`1e400`) are rejected in the raw JSON text before
/// `serde_json::from_str` rounds them into `f64`, while digits inside string
/// literals (including escaped quotes/backslashes), `-0`, `i64` bounds, and
/// finite 17-digit floats remain accepted.
#[test]
fn raw_json_integers_outside_i64_are_rejected_before_float_rounding() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let vectors: Value = serde_json::from_str(VECTORS).expect("the vectors");
    // Build a raw JSON file string by substituting a marker inside `"state"` so
    // the unrepresentable literal never passes through `serde_json::Value`.
    let raw_file = |raw_state: &str| {
        let mut file = object(vectors["base"].clone());
        file.insert("state".to_owned(), json!("__RAW_STATE__"));
        file.remove("digest");
        Value::Object(file)
            .to_string()
            .replace("\"__RAW_STATE__\"", raw_state)
    };

    for (label, raw_state) in [
        (
            "below i64::MIN (-2^63 - 1)",
            r#"{"big":-9223372036854775809}"#,
        ),
        ("past i64::MAX (2^63)", r#"{"big":9223372036854775808}"#),
        (
            "past u64::MAX (2^64 + 1)",
            r#"{"big":18446744073709551617}"#,
        ),
        (
            "huge positive integer",
            r#"{"big":99999999999999999999999999}"#,
        ),
        (
            "huge negative integer",
            r#"{"big":-99999999999999999999999999}"#,
        ),
        (
            "nested below i64::MIN",
            r#"{"a":[1,{"k":-9223372036854775809}]}"#,
        ),
        (
            "nested past u64::MAX",
            r#"{"a":[1,{"k":18446744073709551617}]}"#,
        ),
        ("overflowing positive float", r#"{"inf":1e400}"#),
        ("overflowing negative float", r#"{"inf":-1e400}"#),
    ] {
        let text = raw_file(raw_state);
        let checked = check(&store, &text);
        assert_eq!(
            (checked.drawable, checked.reason.as_deref()),
            (false, Some(reason::SAVED_DAMAGED)),
            "state_check: {label}"
        );
        let refused = restore(&store, &text).expect_err(label);
        assert_eq!(
            refused.reason(),
            Some(reason::SAVED_DAMAGED),
            "surface_restore: {label}"
        );
    }

    // Digits inside JSON strings (even around escaped quotes/backslashes and
    // \uXXXX escapes), bare `-0`, `-0.0`, `i64::MIN`, `i64::MAX`, and finite
    // 17-digit floats must still pass and round-trip.
    let raw_ok = raw_file(
        r#"{"str":"-9223372036854775809 \"18446744073709551617\" \\\"99999999999999999999999999\\\" \u0022-9223372036854775809","neg_zero_bare":-0,"neg_zero":-0.0,"min":-9223372036854775808,"max":9223372036854775807,"frac":0.30000000000000004,"sub":5e-324,"huge":1.7976931348623157e308}"#,
    );
    let checked = check(&store, &raw_ok);
    assert_eq!((checked.drawable, checked.reason), (true, None));
    let drawn = restore(&store, &raw_ok).expect("valid raw numbers restore");
    let got = state(&store, &drawn.surface_id);
    assert_eq!(got["min"], json!(i64::MIN));
    assert_eq!(got["max"], json!(i64::MAX));
    assert_eq!(got["frac"], json!(0.30000000000000004));
    assert_eq!(
        got["neg_zero_bare"].as_f64().map(f64::to_bits),
        Some((-0.0_f64).to_bits())
    );
}
