//! A place's rules through the real dispatcher over a real on-disk replica and
//! a server that judges by the contract's own rules (`keeper_testkit::graph`).
//! The drive is fictional.

use keeper_graph_api::{EntryText, GraphEditAnswerVm, GraphRulesVm};
use keeper_ports::Replica;
use serde_json::{json, Value};

use crate::river_tests::{id, target, upsert, Seed, DB};
use crate::ui::entry_edits::tests::{E, NOTES, PLAN};
use crate::ui::notes::tests::{drive, Drive};
use crate::ui::rules::{AS_THEY_ARE, CHANGED};

const ROOT: u32 = 1;
const LISTS: u32 = 9;

impl Drive {
    async fn rules(&self, place: u32) -> GraphRulesVm {
        let input = json!({"target": target(), "node": id(place)});
        let answer = self.d.call("graph.rules", input).await.expect("an answer");
        serde_json::from_value(answer).expect("an answer's shape")
    }

    async fn says(&self, place: u32) -> Option<String> {
        self.rules(place).await.written.map(|rule| rule.text)
    }

    async fn set(&self, place: u32, rules: &str, before: Option<&str>) -> GraphEditAnswerVm {
        let input =
            json!({"target": target(), "node": id(place), "rules": rules, "before": before});
        let answer = self.d.call("graph.set_rules", input).await;
        serde_json::from_value(answer.expect("an answer")).expect("an answer's shape")
    }

    async fn refused(&self, place: u32, rules: &str, before: Option<&str>) -> String {
        let answer = self.set(place, rules, before).await;
        assert!(!answer.ok && !answer.kept, "{answer:?}");
        answer.sentence
    }

    fn read(&self, sql: &str) -> Vec<Value> {
        let rows = self.replica.query(sql, &[]).expect("read");
        rows.into_iter().map(Value::Object).collect()
    }

    /// Every `Guidance` node, its text and its scope, as the server has them.
    fn guidance(&self) -> Vec<Value> {
        self.read(
            "SELECT n.id AS id, n.title AS title, n.lifecycle AS lifecycle, n.revision AS node, \
               c.revision AS text, json_extract(c.body, '$.inline_text') AS says, \
               e.to_id AS place, e.lifecycle AS scope \
             FROM kg_nodes n JOIN kg_contents c ON c.owner_node_id = n.id \
               JOIN kg_edges e ON e.from_id = n.id AND e.type = 'guidance_scope' \
             WHERE n.kind = 'Guidance' ORDER BY n.id",
        )
    }

    async fn resume(&self) {
        let input = json!({"target": target()});
        self.d.call("graph.resume", input).await.expect("sent");
    }
}

/// E06-REQ-15: saved, changed, taken away and brought back, the rules of a place
/// are one node all along, and each is one change.
#[tokio::test(flavor = "current_thread")]
async fn a_places_rules_are_one_node_all_along() {
    let w = drive();
    assert_eq!(w.says(NOTES).await, None);
    let made = w.set(NOTES, "Write in English.\n", Some("")).await;
    assert!(made.ok && made.kept, "{made:?}");
    let node = made.created_node.expect("a node");
    let [change] = &w.server.changes()[..] else {
        panic!("one change");
    };
    let ops: Vec<_> = change
        .iter()
        .map(|op| op["op"].as_str().expect("op"))
        .collect();
    assert_eq!(ops, ["create_node", "create_content", "create_edge"]);
    let row = |lifecycle: &str, at: &str, text: &str, says: &str| {
        json!({"id": node, "title": "Rules of notes", "lifecycle": lifecycle, "node": at,
            "text": text, "says": says, "place": id(NOTES), "scope": "active"})
    };
    assert_eq!(
        w.guidance(),
        [row("active", "1", "1", "Write in English.\n")]
    );
    let shown = w.rules(NOTES).await;
    let written = shown.written.expect("written");
    assert_eq!(
        (written.id.as_str(), written.text.as_str(), written.waiting),
        (node.as_str(), "Write in English.\n", false)
    );
    assert_eq!((shown.most, shown.why), (8000, None));

    let second = "Write in Polish.";
    assert!(w.set(NOTES, second, Some("Write in English.\n")).await.kept);
    assert_eq!(w.guidance(), [row("active", "1", "2", second)]);

    // Taken away, by blanks too; the text and the scope stay with the node.
    assert!(w.set(NOTES, " \n", Some(second)).await.kept);
    assert_eq!(w.guidance(), [row("archived", "2", "2", second)]);
    assert_eq!(w.says(NOTES).await, None);

    // One undo: the text it had, or the node as any node is restored.
    assert!(w.set(NOTES, second, Some("")).await.kept);
    assert_eq!(w.guidance(), [row("active", "3", "2", second)]);
    assert!(w.set(NOTES, "", None).await.kept);
    let back = w
        .edit(json!({"kind": "restore_node", "node_id": node}))
        .await;
    assert!(back.kept, "{back:?}");
    assert_eq!(w.says(NOTES).await.as_deref(), Some(second));

    // Other rules after they were taken away are written on the same node.
    assert!(w.set(NOTES, "", None).await.kept);
    assert!(w.set(NOTES, "Third.", None).await.kept);
    assert_eq!(w.guidance(), [row("active", "7", "3", "Third.")]);
    assert_eq!(w.server.changes().len(), 8, "each was one change");

    // What they say already is no change, and none where there are none.
    let same = w.set(NOTES, "Third.", None).await;
    assert!(
        same.ok && !same.kept && same.sentence == AS_THEY_ARE,
        "{same:?}"
    );
    let none = w.set(LISTS, "", None).await;
    assert!(none.ok && !none.kept, "{none:?}");
    assert_eq!(w.server.changes().len(), 8);
}

/// Without the server each of them waits, is shown as set, and joins the last:
/// one change is sent, or none where all of it was taken back.
#[tokio::test(flavor = "current_thread")]
async fn rules_written_offline_wait_as_one_change() {
    let w = drive();
    w.server.set_online(false);
    assert!(w.set(NOTES, "One.", Some("")).await.kept);
    let written = w.rules(NOTES).await.written.expect("written");
    assert!(written.waiting && written.text == "One.");
    assert!(w.set(NOTES, "Two.", Some("One.")).await.kept);
    assert_eq!(w.says(NOTES).await.as_deref(), Some("Two."));
    let gone = w.set(NOTES, "", Some("Two.")).await;
    assert!(
        gone.ok && !gone.kept,
        "taken back before it was sent: {gone:?}"
    );
    assert_eq!(w.says(NOTES).await, None);
    assert!(w.set(NOTES, "One.", None).await.kept);
    assert!(w.set(NOTES, "Two.", None).await.kept);
    w.server.set_online(true);
    w.resume().await;
    let [change] = &w.server.changes()[..] else {
        panic!("one change: {:?}", w.server.changes());
    };
    assert_eq!(change[1]["body"]["inline_text"], "Two.");

    // One change of the text and one of the node, sent in turn.
    w.server.set_online(false);
    assert!(w.set(NOTES, "Three.", Some("Two.")).await.kept);
    assert!(w.set(NOTES, "", Some("Three.")).await.kept);
    assert_eq!(w.says(NOTES).await, None);
    let node = w.guidance()[0]["id"].clone();
    let back = w
        .edit(json!({"kind": "restore_node", "node_id": node}))
        .await;
    assert!(back.ok, "{back:?}");
    assert_eq!(w.says(NOTES).await.as_deref(), Some("Three."));
    assert!(w.set(NOTES, "", None).await.kept);
    assert!(w.set(NOTES, "Four.", None).await.ok);
    assert_eq!(w.says(NOTES).await.as_deref(), Some("Four."));
    w.server.set_online(true);
    w.resume().await;
    assert_eq!(w.server.changes().len(), 2, "{:?}", w.server.changes());
    let row = &w.guidance()[0];
    assert_eq!(
        (&row["says"], &row["lifecycle"]),
        (&json!("Four."), &json!("active"))
    );
    assert!(!w.rules(NOTES).await.written.expect("written").waiting);
}

/// E06-REQ-18, and what else is refused before anything is kept.
#[tokio::test(flavor = "current_thread")]
async fn what_cannot_be_a_places_rules_is_refused_with_the_reason() {
    let w = drive();
    let most = "ż".repeat(8000);
    let long = w.refused(NOTES, &format!("{most}x"), None).await;
    assert!(long.contains("8001") && long.contains("8000"), "{long}");
    assert!(
        w.set(NOTES, &most, None).await.kept,
        "characters, not bytes"
    );
    let page = w.refused(PLAN, "Not on a page.", None).await;
    assert!(page.contains("written on a place"), "{page}");
    assert_eq!(w.rules(PLAN).await.why.as_deref(), Some(page.as_str()));
    assert_eq!(w.refused(777, "Nowhere.", None).await, crate::ui::NO_NODE);

    // Another device wrote meanwhile: neither text is lost.
    assert_eq!(w.refused(NOTES, "Mine.", Some("")).await, CHANGED);
    assert_eq!(w.refused(NOTES, "", Some("theirs")).await, CHANGED);
    assert_eq!(w.says(NOTES).await, Some(most));
    assert_eq!(w.server.changes().len(), 1);
}

/// What is written on several places is not this place's to change, and neither
/// is a second one: both are named, and the place's own is one more node.
#[tokio::test(flavor = "current_thread")]
async fn rules_that_reach_other_places_are_named_and_left_alone() {
    let w = drive();
    let mut s = Seed::new();
    for (n, title, places) in [
        (801, "House style", &[NOTES, LISTS][..]),
        (802, "Reading order", &[NOTES][..]),
        (803, "Tone", &[NOTES][..]),
    ] {
        s.node(n, "Guidance", title, json!({}));
        s.ops.push(upsert(
            "kg_contents",
            json!({"graph": DB, "id": id(n + 50), "owner_node_id": id(n), "revision": "1",
                "body": json!({"inline_text": title}).to_string(), "generated_by": null,
                "created_event_id": "e", "updated_event_id": "e",
                "author_actor": "server", "author_client": "server"}),
        ));
        for place in places {
            s.edge("guidance_scope", n, *place, json!({}));
        }
    }
    w.replica.mutate(s.ops).expect("rules of another program");
    let notes = w.rules(NOTES).await;
    assert_eq!(
        notes.written.expect("the first alone").title,
        "Reading order"
    );
    assert_eq!(notes.others, ["House style", "Tone"]);
    let lists = w.rules(LISTS).await;
    assert_eq!(
        (lists.written, lists.others),
        (None, vec!["House style".to_owned()])
    );

    assert!(w.set(LISTS, "Sort by name.", Some("")).await.kept);
    let says: Vec<_> = w.guidance().iter().map(|row| row["says"].clone()).collect();
    assert_eq!(says.len(), 5, "House style twice, for its two places");
    assert_eq!(
        says.iter().filter(|says| **says == "House style").count(),
        2
    );
    assert_eq!(w.says(LISTS).await.as_deref(), Some("Sort by name."));
}

fn ruled(s: &mut Seed, n: u32, text: &str, place: u32) {
    s.node(n, "Guidance", "Rules of notes", json!({}));
    s.ops.push(upsert(
        "kg_contents",
        json!({"graph": DB, "id": id(n + 5_000), "owner_node_id": id(n), "revision": "1",
            "body": json!({"inline_text": text}).to_string(), "generated_by": null,
            "created_event_id": "e", "updated_event_id": "e",
            "author_actor": "server", "author_client": "server"}),
    ));
    s.edge("guidance_scope", n, place, json!({}));
}

/// Two devices that each wrote the first rules of a place offline leave two: one
/// is taken away and brought back beside the other, and neither text is lost.
#[tokio::test(flavor = "current_thread")]
async fn rules_come_back_beside_those_of_another_device() {
    let w = drive();
    let mut s = Seed::new();
    ruled(&mut s, 801, "Mine.", NOTES);
    ruled(&mut s, 802, "Theirs.", NOTES);
    w.replica.mutate(s.ops).expect("two devices");
    let both = w.rules(NOTES).await;
    assert_eq!(both.written.expect("the first").text, "Mine.");
    assert_eq!(both.others.len(), 1);
    assert!(w.set(NOTES, "", Some("Mine.")).await.kept);
    let left = w.rules(NOTES).await;
    assert_eq!(left.written.expect("the other").text, "Theirs.");
    let back = w.set(NOTES, "Mine.", Some("")).await;
    assert!(back.kept, "{back:?}");
    let lifecycles: Vec<_> = w
        .guidance()
        .iter()
        .map(|row| row["lifecycle"].clone())
        .collect();
    assert_eq!(lifecycles, ["active", "active"]);
    assert_eq!(w.says(NOTES).await.as_deref(), Some("Mine."));
    // Any other text is not written over what stands there now.
    assert_eq!(w.refused(NOTES, "New.", Some("")).await, CHANGED);
}

/// More rules than the server sends would leave every agent without any.
#[tokio::test(flavor = "current_thread")]
async fn a_drive_has_room_for_as_many_rules_as_its_server_sends() {
    let w = drive();
    let mut s = Seed::new();
    for n in 0..64 {
        ruled(&mut s, 10_000 + n, &"x".repeat(8_190), LISTS);
    }
    w.replica.mutate(s.ops).expect("many");
    let full = w
        .refused(
            NOTES,
            "One hundred and fifty bytes. ".repeat(6).trim(),
            None,
        )
        .await;
    assert!(full.contains("256 rules of 512 KB"), "{full}");
    assert!(w.set(NOTES, "Short.", None).await.kept);

    let w = drive();
    let mut s = Seed::new();
    for n in 0..255 {
        ruled(&mut s, 11_000 + n, "x", LISTS);
    }
    w.replica.mutate(s.ops).expect("one less than all");
    assert!(w.set(NOTES, "The last one.", None).await.kept);
    assert!(
        w.set(NOTES, "Changed.", None).await.kept,
        "in the place of its own"
    );
    let full = w.refused(2, "One more.", None).await;
    assert!(full.contains("256 rules of 512 KB"), "{full}");
}

/// The `AGENTS.md` of a place's own folder is offered by its entry: of no folder
/// below, of no place without one, and at the root the drive's own. Reading it
/// writes nothing.
#[tokio::test(flavor = "current_thread")]
async fn a_folders_agents_file_is_offered() {
    let w = drive();
    let entry = |n: u32, parent: u32, name: &str, lifecycle: &str| {
        upsert(
            "files_entries",
            json!({"id": id(n), "domain": DB, "drive_key": format!("{DB}/main"),
                "parent_id": id(parent), "name": name, "name_fold": name.to_lowercase(),
                "kind": "file", "content_id": null, "size": 9000, "media_type": null,
                "mtime_ms": 1, "mode": "normal", "revision": "1", "lifecycle": lifecycle,
                "created_event_id": "e", "updated_event_id": "e", "updated_seq": "1",
                "author_actor": "ana", "author_client": "dev1"}),
        )
    };
    for place in [ROOT, NOTES, LISTS] {
        assert_eq!(w.rules(place).await.file, None);
    }
    let rows = vec![
        entry(E + 300, E + NOTES, "Agents.md", "live"),
        entry(E + 301, E + 5, "AGENTS.md", "deleted"),
        entry(E + 302, E + 2, "AGENTS.md", "live"),
    ];
    w.replica.mutate(rows).expect("files");
    let offered = |rules: GraphRulesVm| rules.file.map(|file| (file.entry_id, file.name));
    let named = |n: u32, name: &str| Some((id(n), name.to_owned()));
    assert_eq!(offered(w.rules(NOTES).await), named(E + 300, "Agents.md"));
    assert_eq!(offered(w.rules(5).await), None);
    assert_eq!(offered(w.rules(LISTS).await), None);
    for top in [ROOT, 2] {
        assert_eq!(offered(w.rules(top).await), named(E + 302, "AGENTS.md"));
    }
    // Its text is read when somebody asks for it; here no program has the files.
    let ask = json!({"target": target(), "node": id(NOTES), "copy": true});
    let answer = w.d.call("graph.rules", ask).await.expect("an answer");
    let file = &answer["file"];
    assert_eq!(
        (&file["name"], file.get("text")),
        (&json!("Agents.md"), None)
    );
    let unread = "Agents.md could not be read: no files are open here.";
    assert_eq!(file["unread"], unread);
    let file = w.rules(NOTES).await.file.expect("the file");
    let says = |read: EntryText| {
        let file = crate::ui::rules::copied(file.clone(), read);
        (file.text, file.unread)
    };
    let text = says(EntryText::Text("Be brief.".to_owned()));
    assert_eq!(text, (Some("Be brief.".to_owned()), None));
    let large = says(EntryText::TooLarge);
    assert_eq!(
        large,
        (None, Some("Agents.md is too large to copy.".to_owned()))
    );
    assert!(w.server.changes().is_empty() && w.guidance().is_empty());
}
