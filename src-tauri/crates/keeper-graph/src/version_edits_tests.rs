//! Names of versions and variants (graph-modules E09 S3, D-90) over the drive of
//! [`super::shaped`]: what one change holds, what stays, and that nobody but the
//! person at keeper's own window ends what a name keeps.

use super::*;
use crate::river_tests::node;
use crate::ui::version_edits::{NAMES_ELSEWHERE, NAMES_MOVED, NAMES_STAY, NAMES_UNSEEN, UNNAMED};
use crate::ui::TAKEN_BACK;

const VERSIONS: &str = "keeper:versions";
const VARIANT: &str = "keeper:variant_of";
/// The drive's `plan.md`, by its entry.
const PLAN_FILE: u32 = E + PLAN;

/// `plan.md` as a sync brings it, at `revision`.
fn plan_at(folder: u32, name: &str, revision: u32) -> RowOp {
    holding(
        PLAN_FILE,
        folder,
        name,
        "file",
        "live",
        Some(("text", revision)),
    )
}

fn put(w: &World, rows: Vec<RowOp>) {
    w.replica.mutate(rows).expect("written");
}

/// The names a domain of profile version 3 declares beside those of the fixture.
fn declared() -> Vec<RowOp> {
    [(33, VERSIONS, "property"), (34, VARIANT, "relation")]
        .map(|(n, name, of)| {
            let means = json!({"$definition": {"defines": name, "of": of, "status": "active"}});
            node(n, "Vocabulary", name, means)
        })
        .to_vec()
}

fn at_the_window(link: LinkState, serve: Option<fn(&SyncularReplica, &Value)>) -> World {
    let w = serving("personal", &["ana"], link, serve);
    put(&w, declared());
    put(&w, vec![plan_at(E + NOTES, "plan.md", 9)]);
    w
}

fn connected() -> World {
    at_the_window(LinkState::Connected, Some(serve))
}

fn offline() -> World {
    at_the_window(LinkState::Offline, None)
}

/// The same drive under another program's composition: no window of keeper's is in
/// front of it, as with the command line.
fn a_program() -> World {
    let w = connected();
    let mut recording = Recording::new(Arc::clone(&w.replica), LinkState::Connected);
    recording.serve = Some(Box::new(serve));
    composed(w.dir, w.replica, recording, None)
}

impl World {
    async fn say(&self, edit: Value) -> GraphEditAnswerVm {
        let input = json!({"target": target(), "edit": edit});
        let answer = self.d.call("graph.edit_version", input).await;
        serde_json::from_value(answer.expect("an answer")).expect("an answer's shape")
    }

    async fn name(&self, entry: u32, revision: &str, name: Option<&str>) -> GraphEditAnswerVm {
        let mut edit = json!({"kind": "name", "entry_id": id(entry), "revision": revision});
        if let Some(name) = name {
            edit["name"] = json!(name);
        }
        self.say(edit).await
    }

    /// The names of node `n`'s versions as the drive has them.
    fn names(&self, n: u32) -> Value {
        let row = self.row("kg_nodes", &id(n));
        let held: Value =
            serde_json::from_str(row["properties"].as_str().expect("text")).expect("JSON");
        held.get(VERSIONS).cloned().unwrap_or(Value::Null)
    }

    /// The node standing for entry `n`, with its `keeper:variant_of` edges.
    fn mains(&self, node: &str) -> Vec<String> {
        let rows = self.replica.query(
            "SELECT to_id FROM kg_edges WHERE from_id = ?1 AND type = ?2 AND lifecycle = 'active' \
             ORDER BY to_id",
            &[json!(node), json!(VARIANT)],
        );
        rows.expect("read")
            .iter()
            .map(|row| row["to_id"].as_str().expect("an id").to_owned())
            .collect()
    }
}

fn named(list: &[(&str, &str)]) -> Value {
    list.iter()
        .map(|(revision, name)| json!({"revision": revision, "name": name}))
        .collect()
}

/// `n` as a file whose versions have the names `list`.
fn holds_names(n: u32, list: &Value) -> RowOp {
    node(n, "Resource", "Plan", file(n, json!({ VERSIONS: list })))
}

/// E09-REQ-18: revision 3 is named `sent`; the file is renamed and moved to
/// another folder, and the name stays on revision 3. Naming it sends one change of
/// its node and nothing of the file.
#[tokio::test(flavor = "current_thread")]
async fn a_name_stays_on_its_revision_through_a_rename_and_a_move() {
    let w = connected();
    let before = w.row("files_entries", &id(PLAN_FILE));
    let answer = w.name(PLAN_FILE, "3", Some("  sent ")).await;
    assert!(answer.ok && answer.kept, "{answer:?}");
    assert_eq!(w.names(PLAN), named(&[("3", "sent")]));
    let sent = w.recording.commands();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "graph.apply");
    let ops = sent[0].1["payload"]["ops"].as_array().expect("operations");
    assert_eq!(ops.len(), 1, "{ops:?}");
    assert_eq!(w.row("files_entries", &id(PLAN_FILE)), before);

    let renamed = json!({"kind": "set_title", "node_id": id(PLAN), "title": "Offer"});
    assert!(w.edit(renamed).await.kept);
    put(&w, vec![plan_at(E + OLD, "offer.md", 11)]);
    let moved = w
        .edit(json!({"kind": "hold_entry", "node_id": id(PLAN)}))
        .await;
    assert!(moved.kept, "{moved:?}");
    assert_eq!(w.names(PLAN), named(&[("3", "sent")]));
}

/// E09-REQ-18: a file without a node gets one in its folder with the name, in one
/// change; a second name joins the list.
#[tokio::test(flavor = "current_thread")]
async fn a_file_without_a_node_gets_one_with_the_name() {
    let w = connected();
    let answer = w.name(NEW, "1", Some("signed")).await;
    assert!(answer.kept, "{answer:?}");
    let made = answer.created_node.expect("its node");
    let sent = w.recording.commands();
    assert_eq!(sent.len(), 1);
    let all = sent[0].1["payload"]["ops"].as_array().expect("operations");
    assert_eq!(all.len(), 2, "{all:?}");
    let node = ops(all, "create_node")[0];
    assert_eq!(node["properties"][VERSIONS], named(&[("1", "signed")]));
    let edge = ops(all, "create_edge")[0];
    assert_eq!(
        (&edge["type"], &edge["from_id"], &edge["to_id"]),
        (&json!("contains"), &json!(id(NOTES)), &json!(made))
    );
}

/// E09-REQ-18: a rename and a removal change their one entry and no other, and
/// whoever takes a name away hears what that means.
#[tokio::test(flavor = "current_thread")]
async fn one_entry_changes_and_no_other() {
    let w = connected();
    let three = named(&[("2", "draft"), ("3", "sent"), ("7", "signed")]);
    put(&w, vec![holds_names(PLAN, &three)]);
    let answer = w.name(PLAN_FILE, "3", Some("sent to Ana")).await;
    assert!(answer.kept && answer.note.is_none(), "{answer:?}");
    let renamed = named(&[("2", "draft"), ("3", "sent to Ana"), ("7", "signed")]);
    assert_eq!(w.names(PLAN), renamed);
    // Only its case: the same name, written otherwise.
    assert!(w.name(PLAN_FILE, "7", Some("Signed")).await.kept);

    let answer = w.name(PLAN_FILE, "2", None).await;
    assert!(answer.kept, "{answer:?}");
    assert_eq!(answer.note.as_deref(), Some(UNNAMED));
    let left = named(&[("3", "sent to Ana"), ("7", "Signed")]);
    assert_eq!(w.names(PLAN), left);
    // The same again is no change; one that has none cannot lose it.
    let again = w.name(PLAN_FILE, "7", Some("Signed")).await;
    assert!(again.ok && !again.kept, "{again:?}");
    assert!(!w.name(PLAN_FILE, "2", None).await.ok);

    assert!(w.name(PLAN_FILE, "3", None).await.kept);
    assert!(w.name(PLAN_FILE, "7", None).await.kept);
    assert_eq!(w.names(PLAN), Value::Null, "no empty list is left");
}

/// E09-REQ-19: no name, one of 61 characters, one in use on this file whatever its
/// case, and the 51st are refused, each with why, and nothing is kept or sent.
#[tokio::test(flavor = "current_thread")]
async fn a_bad_name_is_refused_and_says_why() {
    let w = connected();
    put(&w, vec![holds_names(PLAN, &named(&[("3", "sent")]))]);
    let long = "ż".repeat(61);
    for (name, why) in [
        ("", "cannot be empty"),
        ("   ", "cannot be empty"),
        (long.as_str(), "at most 60 characters, and this one has 61"),
        ("Sent", "has the name “sent” already"),
        ("two\nlines", "one line"),
    ] {
        let answer = w.name(PLAN_FILE, "4", Some(name)).await;
        assert!(!answer.ok && !answer.kept, "{name:?}: {answer:?}");
        assert!(answer.sentence.contains(why), "{name:?}: {answer:?}");
    }
    assert!(w.name(PLAN_FILE, "4", Some(&long[..120])).await.kept, "60");

    put(&w, vec![plan_at(E + NOTES, "plan.md", 80)]);
    let numbers: Vec<String> = (1..=50).map(|n| n.to_string()).collect();
    let full: Vec<(&str, &str)> = numbers.iter().map(|n| (n.as_str(), n.as_str())).collect();
    put(&w, vec![holds_names(PLAN, &named(&full))]);
    let answer = w.name(PLAN_FILE, "51", Some("one more")).await;
    assert!(!answer.ok, "{answer:?}");
    assert!(answer.sentence.contains("at most 50"), "{answer:?}");
    // One of the fifty may still be renamed.
    assert!(w.name(PLAN_FILE, "50", Some("last")).await.kept);
}

/// What cannot be named is left alone: a revision the file never had, a list
/// nobody can read, a node that is archived, a drive that does not know the name.
#[tokio::test(flavor = "current_thread")]
async fn what_cannot_be_named_is_left_as_it_is() {
    let w = offline();
    for revision in ["10", "0", "03", "x", ""] {
        let answer = w.name(PLAN_FILE, revision, Some("sent")).await;
        assert!(!answer.ok, "{revision:?}: {answer:?}");
    }
    put(&w, vec![holds_names(PLAN, &json!({"sent": "3"}))]);
    for name in [Some("sent"), None] {
        let answer = w.name(PLAN_FILE, "3", name).await;
        assert!(answer.sentence.contains("cannot read"), "{answer:?}");
    }
    let mut archived = holds_names(PLAN, &named(&[("3", "sent")]));
    if let RowOp::Upsert { values, .. } = &mut archived {
        values.insert("lifecycle".into(), json!("archived"));
    }
    put(&w, vec![archived]);
    assert!(!w.name(PLAN_FILE, "3", None).await.ok);

    let w = window("personal", &["ana"]);
    let answer = w.name(PLAN_FILE, "1", Some("sent")).await;
    assert!(
        answer.sentence.contains("does not know names"),
        "{answer:?}"
    );
    assert!(w.waiting().await.is_empty());
}

/// Names given while the server is away wait as one change, and one taken back
/// before it was sent leaves nothing to send.
#[tokio::test(flavor = "current_thread")]
async fn names_given_offline_wait_as_one_change() {
    let w = offline();
    assert!(w.name(PLAN_FILE, "3", Some("sent")).await.kept);
    // In use, though nobody but this device knows it yet.
    assert!(!w.name(PLAN_FILE, "4", Some("SENT")).await.ok);
    assert!(w.name(PLAN_FILE, "4", Some("signed")).await.kept);
    let all = w.waiting().await;
    assert_eq!(all.len(), 1, "{all:?}");
    let both = named(&[("3", "sent"), ("4", "signed")]);
    assert_eq!(all[0]["set_properties"][VERSIONS], both);

    assert!(w.name(PLAN_FILE, "4", None).await.kept);
    let answer = w.name(PLAN_FILE, "3", None).await;
    assert!(answer.ok, "{answer:?}");
    assert_eq!(answer.sentence, TAKEN_BACK);
    assert!(w.waiting().await.is_empty());
}

/// E09-REQ-18: another device named a version a moment before: the server refuses this
/// one by the node's revision, and the person is told so and asked to look and press
/// again, which gives both.
#[tokio::test(flavor = "multi_thread")]
async fn a_name_another_device_was_quicker_with_is_offered_again() {
    static LATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
    /// The first change meets what another device did just before.
    fn quicker(replica: &SyncularReplica, sent: &Value) {
        if !LATE.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return serve(replica, sent);
        }
        let mut theirs = holds_names(PLAN, &named(&[("5", "signed")]));
        if let RowOp::Upsert { values, .. } = &mut theirs {
            values.insert("revision".into(), json!("2"));
        }
        let refused = receipt(sent, "conflict", Value::Null);
        replica.mutate(vec![theirs, refused]).expect("served");
    }
    let w = at_the_window(LinkState::Connected, Some(quicker));
    let answer = w.name(PLAN_FILE, "3", Some("sent")).await;
    assert!(!answer.ok && !answer.kept, "{answer:?}");
    assert_eq!(answer.sentence, NAMES_MOVED);
    assert_eq!(w.names(PLAN), named(&[("5", "signed")]));
    assert!(w.waiting().await.is_empty(), "nothing of it waits");
    assert!(w.name(PLAN_FILE, "3", Some("sent")).await.kept);
    assert_eq!(w.names(PLAN), named(&[("5", "signed"), ("3", "sent")]));
}

/// A name shown from an older node of the file is not this edit's to change, and counts
/// among those in use: nothing gives the version a second name by mistake.
#[tokio::test(flavor = "current_thread")]
async fn a_name_on_an_older_node_of_the_file_stays() {
    let w = offline();
    let mut older = file(PLAN, json!({ VERSIONS: named(&[("3", "sent")]) }));
    older["okf:status"] = json!("x");
    let mut older = node(980, "Resource", "Plan before", older);
    if let RowOp::Upsert { values, .. } = &mut older {
        values.insert("lifecycle".into(), json!("archived"));
    }
    put(&w, vec![older]);
    for name in [None, Some("signed")] {
        let answer = w.name(PLAN_FILE, "3", name).await;
        assert!(answer.sentence.contains("older node"), "{answer:?}");
    }
    let answer = w.name(PLAN_FILE, "4", Some("SENT")).await;
    assert!(answer.sentence.contains("“sent” already"), "{answer:?}");
    assert!(w.name(PLAN_FILE, "4", Some("signed")).await.kept);
}

/// The names are no property to set or remove among the others: the panel says
/// where they are, and shows them as names.
#[tokio::test(flavor = "current_thread")]
async fn the_names_are_not_changed_among_the_properties() {
    let w = offline();
    let two = named(&[("3", "sent"), ("4", "signed")]);
    put(&w, vec![holds_names(PLAN, &two)]);
    for edit in [
        json!({"kind": "remove_property", "node_id": id(PLAN), "key": VERSIONS}),
        json!({"kind": "set_property", "node_id": id(PLAN), "key": VERSIONS,
               "value": {"kind": "text", "value": "x"}}),
    ] {
        let answer = w.edit(edit).await;
        assert!(answer.sentence.contains(NAMES_ELSEWHERE), "{answer:?}");
    }
    // The map's own search finds the file by them.
    let search = json!({"target": target(), "text": "SIGNED"});
    let found = w.d.call("graph.find", search).await.expect("a page");
    assert_eq!(found["groups"][0]["hits"][0]["node"]["id"], id(PLAN));

    let seen = json!({"target": target(), "node": id(PLAN)});
    let view = w.d.call("graph.view_node", seen).await.expect("the node");
    let row = view["properties"]
        .as_array()
        .and_then(|all| all.iter().find(|row| row["key"] == VERSIONS))
        .expect("the names");
    assert_eq!(row["display"], "sent, signed");
    assert_eq!(row["value"], two);
    assert_eq!(row["reason"], NAMES_ELSEWHERE);
}

/// One change of node `n`'s properties, as a program writes it.
fn changed(n: u32, set: Value, remove: Value) -> Value {
    let mut op = json!({"op": "update_node", "id": id(n), "expected_revision": "1"});
    if set != json!({}) {
        op["set_properties"] = set;
    }
    if remove != json!([]) {
        op["remove_properties"] = remove;
    }
    op
}

async fn asked(w: &World, operation: &str, mut input: Value) -> keeper_runtime_api::Reply {
    input["target"] = target();
    w.d.call(operation, input).await
}

/// D-76: another program on this device may give a name and take none away: not by
/// the edit, not by a change that writes the whole node, not as the approval of a
/// proposal, not by taking a change back. The person at the window may, each way.
#[tokio::test(flavor = "multi_thread")]
async fn no_other_program_takes_a_name_away() {
    let held = named(&[("3", "sent")]);
    let update = |set: Value, remove: Value| changed(PLAN, set, remove);
    let mut elsewhere = file(PLAN + 1, json!({}));
    let locator = elsewhere["$locator"].take();
    let taking = [
        update(json!({}), json!([VERSIONS])),
        update(json!({ VERSIONS: [] }), json!([])),
        update(json!({ VERSIONS: named(&[("4", "sent")]) }), json!([])),
        update(json!({ VERSIONS: named(&[("3", "signed")]) }), json!([])),
        update(json!({ VERSIONS: "sent" }), json!([])),
        // The node with its names led to another file.
        update(json!({ "$locator": locator }), json!([])),
    ];
    let keeping = [
        // A whole node written again, its names among it.
        update(json!({ VERSIONS: held, "okf:status": "x" }), json!([])),
        update(
            json!({ VERSIONS: named(&[("3", "sent"), ("4", "signed")]) }),
            json!([]),
        ),
    ];
    let stays = |answer: &keeper_runtime_api::Reply| match answer {
        Err(error) => error.reason == "forbidden" && error.detail == NAMES_STAY,
        Ok(answer) => answer["ok"] == false && answer["sentence"] == NAMES_STAY,
    };

    let w = a_program();
    put(&w, vec![holds_names(PLAN, &held)]);
    for op in &taking {
        for operation in ["graph.apply", "graph.enqueue"] {
            let answer = asked(&w, operation, json!({"ops": [op]})).await;
            assert!(stays(&answer), "{operation} {op}: {answer:?}");
        }
        let proposal = json!({"change": {"ops": [op]}, "proposal_id": id(990),
            "base_revision": null, "reviewers": ["ana"], "expires_at_ms": null});
        let answer = asked(&w, "graph.propose", proposal).await;
        assert!(stays(&answer), "graph.propose {op}: {answer:?}");
    }
    for (revision, name) in [("3", None), ("3", Some("signed"))] {
        let mut edit = json!({"kind": "name", "entry_id": id(PLAN_FILE), "revision": revision});
        if let Some(name) = name {
            edit["name"] = json!(name);
        }
        let answer = asked(&w, "graph.edit_version", json!({ "edit": edit })).await;
        assert!(stays(&answer), "{edit}: {answer:?}");
    }
    assert!(w.recording.commands().is_empty(), "nothing went out");
    assert_eq!(w.names(PLAN), held);
    for op in &keeping {
        let answer = asked(&w, "graph.enqueue", json!({"ops": [op]})).await;
        assert_eq!(answer.expect("kept")["ok"], true, "{op}");
    }
    // A change over a revision this device does not have may end a name nobody here has
    // heard of, though it keeps the one that is known: another device gave a second one.
    let mut ahead = changed(PLAN, json!({ VERSIONS: held }), json!([]));
    ahead["expected_revision"] = json!("2");
    for operation in ["graph.apply", "graph.enqueue"] {
        let answer = asked(&w, operation, json!({"ops": [ahead]})).await;
        let refused = answer.expect_err("not judged blindly");
        assert_eq!(refused.detail, NAMES_UNSEEN, "{operation}");
    }

    // A name that comes beside the others is anybody's to give.
    let w = a_program();
    put(&w, vec![holds_names(PLAN, &held)]);
    assert!(w.name(PLAN_FILE, "4", Some("signed")).await.kept);

    // The person at the window, by the same change.
    let w = connected();
    put(&w, vec![holds_names(PLAN, &held)]);
    let answer = asked(&w, "graph.enqueue", json!({"ops": [taking[0]]})).await;
    assert_eq!(answer.expect("kept")["ok"], true);
}

/// An approval or a reversal that takes a name away is the person's at keeper's
/// window; the command line may give any other. A revision nobody can read is not
/// approved blindly.
#[tokio::test(flavor = "multi_thread")]
async fn a_program_neither_approves_nor_reverses_a_name_away() {
    let (proposal, event) = (id(991), id(992));
    let digest = "a".repeat(64);
    let images = |names: Option<&Value>| {
        let mut properties = file(PLAN, json!({}));
        if let Some(names) = names {
            properties[VERSIONS] = names.clone();
        }
        json!({"id": id(PLAN), "graph": DB, "kind": "Resource", "title": "Plan",
               "description": null, "description_source_id": null, "properties": properties,
               "lifecycle": "active", "merged_into_id": null, "revision": "1",
               "lifecycle_revision": "1"})
    };
    let held = named(&[("3", "sent")]);
    for takes in [true, false] {
        for window in [true, false] {
            let w = connected();
            put(&w, vec![holds_names(PLAN, &held)]);
            let set = if takes {
                json!({})
            } else {
                json!({"okf:status": "x"})
            };
            let gone = if takes { json!([VERSIONS]) } else { json!([]) };
            let change = json!({"ops": [changed(PLAN, set, gone)]});
            let row = json!({"id": format!("{proposal}/1"), "proposal_id": proposal,
                "revision": "1", "status": "open", "reason": null, "digest": digest,
                "change": change, "reviewers": ["ana"], "expires_at_ms": null,
                "proposer_actor": "scribe", "created_at_ms": 1, "decided_at_ms": null,
                "decided_by": null, "decided_event_id": null});
            let after = images((!takes).then_some(&held));
            let expected = json!([{"entity_type": "node", "id": id(PLAN), "revision": "1",
                "lifecycle_revision": "1"}]);
            let preview = json!({"target_event_id": event, "expected": expected, "outcome": "ready",
                "reason": null, "detail": null,
                "plan": {"target_event_id": event, "target_delta_digest": digest,
                    "target_graph_seq": "4", "retained": [],
                    "ops": [{"entity_type": "node", "entity_id": id(PLAN),
                        "operation": "update", "before_revision": "1", "after_revision": "2",
                        "before_value": images(Some(&held)), "after_value": after}]}});
            let mut recording = Recording::new(Arc::clone(&w.replica), LinkState::Connected);
            recording.answers = Some(Box::new(move |operation, _| match operation {
                "graph.proposal" => vec![row.as_object().cloned().expect("a row")],
                "graph.preview_reversal" => {
                    vec![preview.as_object().cloned().expect("a preview")]
                }
                _ => Vec::new(),
            }));
            let kinds = if window { kinds("personal") } else { None };
            let w = composed(w.dir, w.replica, recording, kinds);
            let decide = |revision: &str| {
                json!({"target": target(), "proposal_id": proposal,
                       "proposal_revision": revision, "proposal_digest": digest,
                       "decision": "approve"})
            };
            let reverse = json!({"target": target(), "event_id": event});
            let forbidden = |answer: keeper_runtime_api::Reply| matches!(answer, Err(error) if error.detail == NAMES_STAY);
            let sent = |operation: &str| {
                let all = w.recording.commands();
                all.iter().any(|(sent, _)| sent == operation)
            };
            let decided = w.d.call("graph.decide", decide("1")).await;
            assert_eq!(forbidden(decided), takes && !window, "{takes} {window}");
            assert_eq!(sent("graph.decide"), !takes || window, "{takes} {window}");
            let reversed = w.d.call("graph.reverse", reverse).await;
            assert_eq!(forbidden(reversed), takes && !window, "{takes} {window}");
            assert_eq!(sent("graph.reverse"), !takes || window, "{takes} {window}");
            if !window {
                let unseen = w.d.call("graph.decide", decide("2")).await;
                assert!(unseen.is_err(), "{unseen:?}");
            }
        }
    }
}

// ── variants ───────────────────────────────────────────────────────────

const ACME: u32 = E + 400;
const BOLT: u32 = E + 401;

/// New files beside `plan.md`, as the drive has them after a copy.
fn copies() -> Vec<RowOp> {
    vec![
        entry(ACME, E + NOTES, "plan Acme.md", "file", "live"),
        entry(BOLT, E + NOTES, "plan Bolt.md", "file", "live"),
    ]
}

fn from(entry: u32, of: &str) -> Value {
    json!({"kind": "variant", "entry_id": id(entry), "of": of})
}

/// E09-REQ-20: a variant is placed beside the main file and tied to it in one
/// change; a variant of that variant is tied to the main file as well: two edges
/// to one main file, and no chain.
#[tokio::test(flavor = "current_thread")]
async fn a_variant_of_a_variant_is_tied_to_the_main_file() {
    let w = connected();
    put(&w, copies());
    let first = w.say(from(ACME, &id(PLAN))).await;
    assert!(first.kept, "{first:?}");
    let acme = first.created_node.expect("its node");
    let sent = w.recording.commands();
    let all = sent[0].1["payload"]["ops"].as_array().expect("operations");
    assert_eq!(all.len(), 3, "{all:?}");
    assert_eq!(ops(all, "create_node")[0]["title"], "plan Acme");
    assert!(ops(all, "create_node")[0]["properties"]
        .get("keeper:written")
        .is_none());

    let second = w.say(from(BOLT, &acme)).await;
    let bolt = second.created_node.expect("its node");
    for variant in [&acme, &bolt] {
        assert_eq!(w.mains(variant), [id(PLAN)]);
    }
    assert!(w.mains(&id(PLAN)).is_empty());

    // Where the drive's import was first, the node it made is tied, once.
    let bound = json!({"entry_id": id(BOLT), "graph": DB, "node_id": bolt,
        "node_kind": "Resource"});
    put(&w, vec![upsert("kg_file_refs", bound)]);
    let again = w.say(from(BOLT, &acme)).await;
    assert!(again.ok && !again.kept, "{again:?}");
}

/// The drive's import makes the copy's node in the moment the tie is sent: the server
/// refuses a second node, and the one that stands is tied, with the mark of outside
/// content its source has.
#[tokio::test(flavor = "multi_thread")]
async fn a_variant_is_tied_where_the_import_was_quicker() {
    static LATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
    fn quicker(replica: &SyncularReplica, sent: &Value) {
        if !LATE.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return serve(replica, sent);
        }
        let refused = receipt(sent, "conflict", Value::Null);
        let imported = node(ACME - E, "Resource", "plan Acme", file(ACME - E, json!({})));
        let bound = reference(ACME - E, "Resource");
        replica
            .mutate(vec![imported, bound, refused])
            .expect("served");
    }
    let w = at_the_window(LinkState::Connected, Some(quicker));
    put(&w, copies());
    let outside = file(PLAN, json!({"okf:integrity": "untrusted"}));
    put(&w, vec![node(PLAN, "Resource", "Plan", outside)]);
    let made = w.say(from(ACME, &id(PLAN))).await;
    assert!(made.kept, "{made:?}");
    assert_eq!(w.mains(&id(ACME - E)), [id(PLAN)]);
    let held = w.row("kg_nodes", &id(ACME - E));
    assert!(held["properties"]
        .as_str()
        .is_some_and(|text| text.contains("untrusted")));
}

/// A copy of a saved panel is outside content under any name a person gives it:
/// the name of what was copied says so, though its node has no mark, as one that
/// the server's import made. A variant of that variant has the mark from it, and
/// a copy of an ordinary file has none.
#[tokio::test(flavor = "current_thread")]
async fn a_variant_of_a_saved_panel_keeps_the_mark() {
    for (name, outside) in [
        ("Trip.panel.md", true),
        ("before.PANEL.json", true),
        ("solar.panels.md", false),
    ] {
        let w = connected();
        put(&w, copies());
        put(&w, vec![plan_at(E + NOTES, name, 10)]);
        let source = w.row("kg_nodes", &id(PLAN));
        let held = source["properties"].as_str().expect("text");
        assert!(!held.contains("okf:integrity"), "the source has no mark");
        let first = w.say(from(ACME, &id(PLAN))).await;
        let acme = first.created_node.expect("its node");
        let second = w.say(from(BOLT, &acme)).await;
        let bolt = second.created_node.expect("its node");
        for made in [&acme, &bolt] {
            let row = w.row("kg_nodes", made);
            let held: Value =
                serde_json::from_str(row["properties"].as_str().expect("text")).expect("JSON");
            let mark = outside.then(|| json!("untrusted"));
            assert_eq!(held.get("okf:integrity"), mark.as_ref(), "{name}: {held}");
        }
    }
}

/// A main file that is gone is no main file: a variant of what was its variant is
/// tied to that. Nothing is tied to itself, and only files are tied.
#[tokio::test(flavor = "current_thread")]
async fn a_variant_is_tied_to_a_main_file_that_stands() {
    let w = connected();
    put(&w, copies());
    put(&w, vec![reference(ACME - E, "Resource")]);
    let acme = ACME - E;
    let mut gone = node(PLAN, "Resource", "Plan", file(PLAN, json!({})));
    if let RowOp::Upsert { values, .. } = &mut gone {
        values.insert("lifecycle".into(), json!("archived"));
    }
    let untrusted = json!({"okf:integrity": "untrusted"});
    put(
        &w,
        vec![node(acme, "Resource", "Acme", file(acme, untrusted)), gone],
    );
    let mut s = Seed::new();
    s.edge(VARIANT, acme, PLAN, json!({}));
    s.edge("contains", NOTES, acme, json!({}));
    for op in &mut s.ops {
        if let RowOp::Upsert { values, .. } = op {
            let own = values["id"]
                .as_str()
                .expect("an id")
                .replace("01JF", "01JV");
            values.insert("id".into(), json!(own));
        }
    }
    put(&w, s.ops);
    let made = w.say(from(BOLT, &id(acme))).await;
    let bolt = made.created_node.expect("its node");
    assert_eq!(w.mains(&bolt), [id(acme)]);
    // What it was copied from is outside content, and so is it.
    let held = w.row("kg_nodes", &bolt);
    assert!(held["properties"]
        .as_str()
        .is_some_and(|text| text.contains("untrusted")));

    for (edit, why) in [
        (from(ACME, &id(acme)), "no variant of itself"),
        (from(BOLT, &id(NOTES)), "Only a file"),
        (from(BOLT, &id(4_444)), "not in the graph"),
    ] {
        let answer = w.say(edit).await;
        assert!(answer.sentence.contains(why), "{why}: {answer:?}");
    }
    let old = window("personal", &["ana"]);
    put(&old, copies());
    let answer = old.say(from(ACME, &id(PLAN))).await;
    assert!(
        answer.sentence.contains("does not know variants"),
        "{answer:?}"
    );
}

/// Two that call each other their main file, and a variant tied offline before
/// its main file's node was sent.
#[tokio::test(flavor = "current_thread")]
async fn a_tie_ends_where_two_name_each_other_and_waits_with_its_main_file() {
    let w = offline();
    put(&w, copies());
    let main = w.name(NEW, "1", Some("first")).await;
    let main = main.created_node.expect("its node");
    let made = w.say(from(ACME, &main)).await;
    assert!(made.kept, "{made:?}");
    let variant = made.created_node.expect("its node");
    let next = w.say(from(BOLT, &variant)).await;
    assert!(next.kept, "{next:?}");
    let all = w.waiting().await;
    let ties: Vec<_> = ops(&all, "create_edge")
        .into_iter()
        .filter(|edge| edge["type"] == VARIANT)
        .map(|edge| edge["to_id"].clone())
        .collect();
    assert_eq!(ties, [json!(main), json!(main)]);

    let w = connected();
    put(&w, copies());
    let mut s = Seed::new();
    s.edge(VARIANT, PLAN, SHARED, json!({}));
    s.edge(VARIANT, SHARED, PLAN, json!({}));
    for op in &mut s.ops {
        if let RowOp::Upsert { values, .. } = op {
            let own = values["id"]
                .as_str()
                .expect("an id")
                .replace("01JF", "01JV");
            values.insert("id".into(), json!(own));
        }
    }
    put(&w, s.ops);
    let made = w.say(from(ACME, &id(PLAN))).await;
    assert!(made.kept, "it ends: {made:?}");
}
