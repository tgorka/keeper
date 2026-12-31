//! The door over the contract's own tables: whatever is asked of the lesser
//! replica, nothing of a note that is left out is in the answer.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_ports::{Replica as _, ReplicaError, Source};
use keeper_testkit::tables::Tables;
use serde_json::{json, Map, Value};

use crate::judged::content_id;
use crate::{At, Door, Texts};

type Row = Map<String, Value>;

/// The texts of this device and of the server, by content id.
#[derive(Default)]
struct Shelf {
    here: Mutex<HashMap<String, Vec<u8>>>,
    there: Mutex<HashMap<String, Vec<u8>>>,
    fetched: AtomicUsize,
}

impl Texts for Shelf {
    fn here(&self, _: At<'_>, content: &str, _: u64) -> Option<Vec<u8>> {
        self.here.lock().expect("here").get(content).cloned()
    }
    fn fetch(&self, _: At<'_>, content: &str, _: u64, _: u64) -> Option<Vec<u8>> {
        self.fetched.fetch_add(1, Ordering::SeqCst);
        self.there.lock().expect("there").get(content).cloned()
    }
}

const DOMAIN: &str = "mine";
const SERVER: &str = "https://hq.example";
const OPEN: &str = "Words.\n";

/// A ULID that ends in `name`, which has none of the letters one lacks.
fn id(name: &str) -> String {
    let name = name.to_ascii_uppercase().replace(['I', 'L', 'O', 'U'], "0");
    format!("01J{}{name}", "0".repeat(23 - name.len()))
}

/// The rows of a device that holds the domain.
fn held() -> Arc<Tables> {
    let tables = Tables::new();
    tables
        .granted
        .lock()
        .expect("granted")
        .push(DOMAIN.to_owned());
    Arc::new(tables)
}

struct World {
    tables: Arc<Tables>,
    shelf: Arc<Shelf>,
    door: Door,
    source: Source,
}

impl World {
    fn new() -> Self {
        let (tables, shelf) = (held(), Arc::new(Shelf::default()));
        let world = Self {
            door: Door::new(None, shelf.clone()),
            source: Source {
                database: DOMAIN.to_owned(),
                replica: tables.clone(),
                actor: "ana".to_owned(),
                client: "device".to_owned(),
            },
            tables,
            shelf,
        };
        world.folder("root", "root", "notes");
        world
    }

    fn lesser(&self) -> Source {
        self.door.source(SERVER, &self.source)
    }

    fn folder(&self, name: &str, parent: &str, called: &str) {
        self.tables.put(
            "files_entries",
            json!({"id": id(name), "parent_id": id(parent), "name": called, "kind": "dir",
                "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live"}),
        );
    }

    /// The file `<name>.md` in `folder`, its text on this device when `here`.
    fn file(&self, name: &str, folder: &str, text: &str, here: bool) {
        self.named(name, &format!("{name}.md"), folder, text, here);
    }

    fn named(&self, name: &str, called: &str, folder: &str, text: &str, here: bool) {
        let content = content_id(text.as_bytes());
        self.tables.put(
            "files_entries",
            json!({"id": id(name), "parent_id": id(folder), "name": called, "kind": "file",
                "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
                "content_id": content, "size": text.len()}),
        );
        let shelf = if here {
            &self.shelf.here
        } else {
            &self.shelf.there
        };
        shelf
            .lock()
            .expect("shelf")
            .insert(content, text.as_bytes().to_vec());
    }

    fn node(&self, name: &str, kind: &str, more: Value) {
        let mut row = json!({"id": id(&format!("n{name}")), "graph": DOMAIN, "kind": kind,
            "title": format!("title-{name}"), "description": format!("words-{name}"),
            "properties": {}, "lifecycle": "active"});
        let fields = row.as_object_mut().expect("a row");
        fields.extend(more.as_object().expect("fields").clone());
        self.tables.put("kg_nodes", row);
    }

    fn node_of(&self, name: &str, kind: &str) {
        self.node_with(name, kind, json!({}));
    }

    fn node_with(&self, name: &str, kind: &str, more: Value) {
        self.node(name, kind, more);
        self.tables.put(
            "kg_file_refs",
            json!({"entry_id": id(name), "graph": DOMAIN, "node_id": id(&format!("n{name}")),
                "node_kind": kind}),
        );
    }

    fn tag(&self, node: &str, tag: &str) {
        let known = self
            .tables
            .query("SELECT id FROM kg_tags WHERE text = ?1", &[json!(tag)])
            .expect("tags");
        if known.is_empty() {
            self.tables.put(
                "kg_tags",
                json!({"id": id(&format!("t{tag}")), "graph": DOMAIN, "text": tag}),
            );
        }
        self.tables.put(
            "kg_node_tags",
            json!({"id": format!("{node}/{tag}"), "graph": DOMAIN, "node_id": id(&format!("n{node}")),
                "tag_id": id(&format!("t{tag}"))}),
        );
    }

    fn edge(&self, from: &str, to: &str, kind: &str) {
        self.tables.put(
            "kg_edges",
            json!({"id": id(&format!("e{from}{to}")), "graph": DOMAIN,
                "from_id": id(&format!("n{from}")), "to_id": id(&format!("n{to}")),
                "type": kind, "properties": {}, "lifecycle": "active"}),
        );
    }

    /// The five notes every table is looked through with.
    fn five() -> Self {
        Self::five_with(&json!({}))
    }

    /// The same, each with a node of these `properties`.
    fn five_with(properties: &Value) -> Self {
        let world = Self::new();
        world.folder("folder", "root", "folder");
        for (name, text, here) in [
            ("props", "---\ntags: [private]\n---\nsecret-props\n", true),
            ("text", "secret-text #private/a\n", true),
            ("node", "secret-node\n", true),
            ("unread", "secret-unread\n", false),
            ("open", OPEN, true),
        ] {
            world.file(name, "folder", text, here);
            world.node_with(name, "Resource", json!({"properties": properties}));
            world.tag(name, "work");
            world.tag(name, &format!("only{name}"));
        }
        world.tag("node", "private");
        world.node_of("folder", "Collection");
        for name in ["props", "text", "node", "unread", "open"] {
            world.edge("folder", name, "contains");
            world.edge("open", name, "mentions");
        }
        world
    }

    fn all(&self, table: &str) -> Vec<Row> {
        self.lesser()
            .replica
            .query(&format!("SELECT * FROM {table}"), &[])
            .unwrap_or_else(|error| panic!("{table}: {error}"))
    }

    fn ids(&self, table: &str) -> Vec<String> {
        let mut ids: Vec<String> = self
            .all(table)
            .iter()
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect();
        ids.sort();
        ids
    }

    fn sees(&self, name: &str) -> bool {
        self.ids("files_entries").contains(&id(name))
    }
}

const LEFT: [&str; 4] = ["props", "text", "node", "unread"];

/// Nothing in `rows` names one of the four.
fn quiet(what: &str, rows: &[Row]) {
    let said = json!(rows).to_string();
    for name in LEFT {
        for part in [
            id(name),
            id(&format!("n{name}")),
            format!("title-{name}"),
            format!("words-{name}"),
            format!("{name}.md"),
            format!("only{name}"),
            format!("secret-{name}"),
        ] {
            assert!(!said.contains(&part), "{what} says {part}: {said}");
        }
    }
    assert!(!said.contains("\"private"), "{what} names the mark: {said}");
}

#[test]
fn no_table_says_anything_of_a_note_that_is_left_out() {
    let world = World::five();
    let (event, content) = (id("event"), content_id(b"secret-props\n"));
    world.tables.put(
        "files_events",
        json!({"id": event, "domain": DOMAIN, "op_count": 5}),
    );
    for (at, name) in ["props", "text", "node", "unread", "open"]
        .into_iter()
        .enumerate()
    {
        world.tables.put(
            "files_event_ops",
            json!({"id": format!("{event}/{at}"), "event_id": event, "ordinal": at,
                "entity_type": "entry", "entity_id": id(name), "operation": "move",
                "after_value": {"name": format!("{name}.md")}}),
        );
        world.tables.put(
            "files_facts",
            json!({"id": format!("facts-{name}"), "domain": DOMAIN,
                "content_id": world.source.replica
                    .query("SELECT content_id FROM files_entries WHERE id = ?1", &[json!(id(name))])
                    .expect("entry")[0]["content_id"],
                "facts": {"title": format!("title-{name}")}}),
        );
        world.tables.put(
            "kg_contents",
            json!({"id": id(&format!("c{name}")), "graph": DOMAIN,
                "owner_node_id": id(&format!("n{name}")),
                "body": {"inline_text": format!("words-{name}")}}),
        );
        world.tables.put(
            "kg_event_ops",
            json!({"id": format!("g/{at}"), "event_id": "g", "ordinal": at, "graph": DOMAIN,
                "entity_type": "node", "entity_id": id(&format!("n{name}")), "operation": "update",
                "after_value": {"title": format!("title-{name}")}}),
        );
        world.tables.put(
            "kg_proposals",
            json!({"id": format!("p{at}/1"), "graph": DOMAIN, "proposal_id": format!("p{at}"),
                "revision": "1", "status": "open", "created_at_ms": 1, "reviewers": [],
                "source_labels": [], "change": {"ops": [{"update_node": {
                    "id": id(&format!("n{name}")), "title": format!("title-{name}")}}]}}),
        );
        world.tables.put(
            "jobs",
            json!({"id": format!("job-{name}"), "domain": DOMAIN, "attempt": 1,
                "input": {"entry_id": id(name)}, "note": format!("reads {name}.md")}),
        );
        world.tables.put(
            "rooms",
            json!({"id": format!("room-{name}"), "title": format!("title-{name}"),
                "entry_id": id(name), "invite": []}),
        );
        world.tables.put(
            "room_messages",
            json!({"id": format!("message-{name}"), "room_id": format!("room-{name}"),
                "body": format!("words-{name}"), "to_actors": []}),
        );
    }
    world.tables.put(
        "files_event_ops",
        json!({"id": format!("{event}/9"), "event_id": event, "ordinal": 9, "entity_type": "entry",
            "entity_id": id("open"), "operation": "replace", "before_content_id": content}),
    );
    world.tables.put(
        "kg_events",
        json!({"id": "g", "graph": DOMAIN, "op_count": 5}),
    );

    for (table, count) in [
        ("files_entries", 3),
        ("files_event_ops", 1),
        ("files_events", 1),
        ("files_facts", 1),
        ("kg_nodes", 2),
        ("kg_edges", 2),
        ("kg_tags", 2),
        ("kg_node_tags", 2),
        ("kg_file_refs", 2),
        ("kg_contents", 1),
        ("kg_event_ops", 1),
        ("kg_events", 1),
        ("kg_proposals", 1),
        ("jobs", 1),
        ("rooms", 1),
        ("room_messages", 1),
    ] {
        let rows = world.all(table);
        quiet(table, &rows);
        assert_eq!(rows.len(), count, "{table}: {rows:?}");
    }
    assert_eq!(world.all("files_events")[0]["op_count"], 1);
    assert_eq!(world.all("kg_events")[0]["op_count"], 1);

    // What the statement joins, counts and groups is over the lesser tables, too.
    let counted = world
        .lesser()
        .replica
        .query(
            "WITH RECURSIVE below (id) AS (SELECT id FROM kg_nodes WHERE kind = ?1 \
               UNION SELECT e.to_id FROM below b JOIN kg_edges e ON e.from_id = b.id) \
             SELECT t.text AS tag, count(*) AS many FROM below b \
               JOIN kg_node_tags m ON m.node_id = b.id JOIN kg_tags t ON t.id = m.tag_id \
             GROUP BY t.text ORDER BY t.text",
            &[json!("Collection")],
        )
        .expect("a statement of its own");
    assert_eq!(
        json!(counted),
        json!([{"tag": "onlyopen", "many": 1}, {"tag": "work", "many": 1}])
    );
}

#[test]
fn a_mark_on_a_folder_or_a_collection_covers_what_lies_in_it() {
    let world = World::new();
    world.folder("folder", "root", "folder");
    world.folder("inner", "folder", "inner");
    world.file("deep", "inner", OPEN, true);
    world.named("picture", "picture.png", "inner", "bytes", true);
    world.node_of("folder", "Collection");
    world.node_of("deep", "Resource");
    world.node("place", "Collection", json!({}));
    world.node("bare", "Concept", json!({}));
    world.edge("place", "bare", "contains");
    assert!(world.sees("deep") && world.sees("picture"));

    world.tag("folder", "Private");
    assert!(!world.sees("folder") && !world.sees("inner"));
    assert!(!world.sees("deep") && !world.sees("picture") && world.sees("root"));
    assert!(!world.ids("kg_nodes").contains(&id("ndeep")));
    assert!(world.ids("kg_nodes").contains(&id("nbare")));

    world.tag("place", "private/a");
    assert!(world.ids("kg_nodes").is_empty());
    let input = json!({"drive": "Notes", "path": "Folder/inner/new.md"});
    let names = |input: &Value, changes| {
        world
            .door
            .names(SERVER, &world.source, input, changes)
            .expect("known")
    };
    assert!(names(&input, false), "a new file below it");
    assert!(
        names(&json!({"path": "folder/inner"}), false),
        "without a drive"
    );
    assert!(!names(
        &json!({"drive": "notes", "path": "other.md"}),
        false
    ));
    // The drive's root is not private, but moving it moves what is.
    let root = json!({"drive": "notes", "path": ""});
    assert!(!names(&root, false) && names(&root, true));
    assert!(names(&json!({"entry": id("root")}), true));
    assert!(names(
        &json!({"drive": "notes", "path": "a.md", "to": "folder/a.md"}),
        true
    ));
}

/// That a text is the person's own writing (`keeper:written`) is one thing, and that nobody else is
/// to read it another: a note that loses the first, or never had it, is as closed as before.
#[test]
fn a_private_note_is_closed_whether_or_not_it_is_marked_as_the_persons_own_writing() {
    for properties in [
        json!({}),
        json!({"keeper:written": false}),
        json!({"keeper:written": true}),
    ] {
        let world = World::five_with(&properties);
        for table in ["files_entries", "kg_nodes", "kg_edges", "kg_file_refs"] {
            quiet(&format!("{table}, {properties}"), &world.all(table));
        }
        assert!(world.sees("open"), "{properties}");
        assert!(world.ids("kg_nodes").contains(&id("nopen")));
    }
}

#[test]
fn a_node_that_was_merged_and_a_node_of_the_same_file_share_the_mark() {
    let world = World::new();
    world.file("one", "root", OPEN, true);
    world.node_of("one", "Resource");
    world.node(
        "old",
        "Resource",
        json!({"lifecycle": "merged", "merged_into_id": id("none")}),
    );
    assert!(world.sees("one"));
    world.tag("old", "private");
    assert!(!world.sees("one") && world.ids("kg_nodes").is_empty());
}

#[test]
fn a_recording_is_private_as_a_whole() {
    let world = World::new();
    world.folder("take", "root", "2026-12-26 A talk");
    world.folder("tracks", "take", "tracks");
    world.named("manifest", "manifest.json", "take", "{}", true);
    world.named("sound", "audio.m4a", "tracks", "sound", true);
    world.file("transcript", "take", "Said.\n", true);
    world.folder("code", "root", "code");
    world.named("package", "manifest.json", "code", "{}", true);
    world.file("readme", "code", "Read. #private\n", true);
    world
        .tables
        .run("UPDATE files_entries SET name = 'transcript.md' WHERE name = 'transcript.md'");
    for name in ["take", "manifest", "sound", "transcript"] {
        assert!(world.sees(name), "{name}");
    }
    world.node_of("sound", "Resource");
    world.tag("sound", "private");
    for name in ["take", "manifest", "sound", "transcript"] {
        assert!(!world.sees(name), "{name}");
    }
    // A folder that only has a manifest is no recording.
    assert!(world.sees("package") && world.sees("code") && !world.sees("readme"));
}

#[test]
fn a_folder_keeps_its_name_and_loses_the_words_a_model_made_of_its_members() {
    let world = World::new();
    world.folder("outer", "root", "outer");
    world.folder("inner", "outer", "inner");
    world.file("marked", "inner", "a #private\n", true);
    let made = json!({"properties": {"okf:generator": "okf.describe", "okf:summary": {"$ref": 1},
        "keeper:priority": 10}});
    for name in ["outer", "inner"] {
        world.node(name, "Collection", made.clone());
        world.tables.put(
            "kg_file_refs",
            json!({"entry_id": id(name), "graph": DOMAIN, "node_id": id(&format!("n{name}")),
                "node_kind": "Collection"}),
        );
    }
    world.node("own", "Collection", json!({}));
    world.edge("own", "inner", "contains");
    let rows = world.all("kg_nodes");
    let of = |name: &str| {
        rows.iter()
            .find(|row| row["id"] == json!(id(&format!("n{name}"))))
            .unwrap_or_else(|| panic!("{name} is there"))
    };
    for name in ["outer", "inner"] {
        assert_eq!(of(name)["title"], format!("title-{name}"));
        assert_eq!(of(name)["description"], Value::Null);
        let properties = of(name)["properties"].as_str().expect("properties");
        assert!(!properties.contains("okf:summary") && properties.contains("keeper:priority"));
    }
    assert_eq!(
        of("own")["description"],
        "words-own",
        "a person's own words"
    );
}

#[test]
fn a_text_the_map_holds_and_a_nodes_own_words_carry_the_mark_too() {
    let world = World::new();
    for name in ["body", "broken", "said", "open"] {
        world.node(name, "Note", json!({}));
    }
    for (name, text) in [
        ("body", "a #private b"),
        ("broken", "---\ntags: [a\n"),
        ("open", "a word on private life --- and more"),
    ] {
        world.tables.put(
            "kg_contents",
            json!({"id": id(&format!("c{name}")), "graph": DOMAIN,
                "owner_node_id": id(&format!("n{name}")), "body": {"inline_text": text}}),
        );
    }
    world
        .tables
        .run("UPDATE kg_nodes SET description = 'Kept #Private.' WHERE title = 'title-said'");
    assert_eq!(world.ids("kg_nodes"), [id("nopen")]);
    assert_eq!(world.ids("kg_contents"), [id("copen")]);
}

/// While more is known to come than is here, a mark may be among it: nothing of the domain is told,
/// and whoever asks hears that, not that there is nothing.
#[test]
fn nothing_is_told_of_a_domain_of_which_more_is_to_come() {
    let world = World::new();
    world.node("open", "Note", json!({}));
    let lesser = world.lesser();
    let ask = || lesser.replica.query("SELECT id FROM kg_nodes", &[]);
    let left_out = |patience| world.door.left_out(SERVER, &world.source, patience);
    let moment = Duration::from_millis(50);
    assert_eq!(ask().expect("rows").len(), 1);
    let before = left_out(moment).expect("read").expect("whole");

    let is_behind = |now| world.tables.is_behind.store(now, Ordering::SeqCst);
    is_behind(true);
    let Err(ReplicaError::Remote {
        code, retryable, ..
    }) = ask()
    else {
        panic!("it is told");
    };
    assert_eq!((code.as_str(), retryable), (crate::BEHIND, true));
    assert!(left_out(moment).expect("read").is_none());
    // The person's own replica is not asked for leave.
    let own = world.source.replica.query("SELECT id FROM kg_nodes", &[]);
    assert_eq!(own.expect("rows").len(), 1);

    // The rest comes while somebody waits, and a mark with it.
    std::thread::scope(|scope| {
        let waits = scope.spawn(|| left_out(Duration::from_secs(9)).expect("read"));
        std::thread::sleep(moment);
        world.tables.put(
            "kg_contents",
            json!({"id": id("cone"), "graph": DOMAIN, "owner_node_id": id("nopen"),
                "body": {"inline_text": "kept #private"}}),
        );
        is_behind(false);
        let after = waits.join().expect("ends").expect("whole");
        assert!(!before.covers(&after), "something is private now");
        assert!(after.covers(&before) && after.covers(&after));
    });
    assert!(ask().expect("rows").is_empty());
}
#[test]
fn an_older_version_is_shown_once_it_was_judged_open_itself() {
    let world = World::new();
    world.file("note", "root", OPEN, true);
    let (marked, plain) = ("Once. #private\n", "Once.\n");
    for (at, text) in [marked, plain].into_iter().enumerate() {
        world.tables.put(
            "files_event_ops",
            json!({"id": format!("e/{at}"), "event_id": "e", "ordinal": at, "entity_type": "entry",
                "entity_id": id("note"), "operation": "replace",
                "after_content_id": content_id(text.as_bytes())}),
        );
        world
            .shelf
            .there
            .lock()
            .expect("there")
            .insert(content_id(text.as_bytes()), text.as_bytes().to_vec());
    }
    assert!(
        world.ids("files_event_ops").is_empty(),
        "nobody has read them"
    );
    let versions = [marked, plain].map(|text| (content_id(text.as_bytes()), text.len() as u64));
    world
        .door
        .read_versions(SERVER, DOMAIN, &id("note"), "note.md", &versions);
    assert_eq!(world.ids("files_event_ops"), ["e/1"]);
    world.node_of("note", "Resource");
    world.tag("note", "private");
    assert!(
        world.ids("files_event_ops").is_empty(),
        "the file is private now"
    );
}

#[test]
fn a_file_asked_for_by_name_is_read_and_a_list_says_how_many_were_not() {
    let world = World::new();
    world.folder("folder", "root", "folder");
    world.file("first", "folder", OPEN, false);
    for at in 0..6 {
        world.file(
            &format!("more{at}"),
            "folder",
            &format!("Words {at}.\n"),
            false,
        );
    }
    world.file("marked", "root", "a #private\n", false);
    let unread = |folder: Option<&str>| {
        world
            .door
            .unread_in(SERVER, &world.source, folder)
            .expect("known")
    };
    assert_eq!(unread(None), 8);
    assert_eq!(
        world.shelf.fetched.load(Ordering::SeqCst),
        0,
        "a count reads none"
    );

    let asked = |name: &str| {
        let input = json!({"entry": id(name)});
        world
            .door
            .names(SERVER, &world.source, &input, false)
            .expect("known")
    };
    assert!(!asked("first") && world.sees("first"));
    assert!(asked("marked") && !world.sees("marked"));
    assert_eq!(world.shelf.fetched.load(Ordering::SeqCst), 2);
    assert_eq!(unread(None), 6);

    assert_eq!(
        unread(Some(&id("folder"))),
        2,
        "four of them were read for it"
    );
    assert_eq!(unread(Some(&id("folder"))), 0);
    assert!(world.sees("more5"));
    assert_eq!(unread(None), 0);
}

#[test]
fn a_text_that_cannot_be_had_stays_out_and_the_server_is_left_alone_for_a_while() {
    let world = World::new();
    world.file("lost", "root", OPEN, false);
    world.shelf.there.lock().expect("there").clear();
    let input = json!({"entry": id("lost")});
    for _ in 0..3 {
        assert!(world
            .door
            .names(SERVER, &world.source, &input, false)
            .expect("known"));
    }
    assert_eq!(world.shelf.fetched.load(Ordering::SeqCst), 1);
    assert!(!world.sees("lost"));
}

#[test]
fn a_change_of_the_rows_is_seen_by_the_very_next_question() {
    let world = World::new();
    world.file("note", "root", OPEN, true);
    let lesser = world.lesser();
    let here = || {
        lesser
            .replica
            .query("SELECT id FROM files_entries WHERE kind = 'file'", &[])
            .expect("rows")
            .len()
    };
    assert_eq!(here(), 1);
    // The same file with other bytes, which nobody has read.
    world.tables.run(&format!(
        "UPDATE files_entries SET content_id = '{}' WHERE kind = 'file'",
        content_id(b"other")
    ));
    assert_eq!(here(), 0);
}

#[test]
fn what_the_server_answers_goes_through_the_same_door() {
    let world = World::five();
    let row = |name: &str| {
        json!({"node": {"id": id(&format!("n{name}")), "title": format!("title-{name}"),
            "lifecycle": "active"}})
        .as_object()
        .expect("a row")
        .clone()
    };
    *world.tables.remote.lock().expect("remote") =
        ["props", "text", "node", "unread", "open", "never"]
            .map(row)
            .to_vec();
    let rows = world
        .lesser()
        .replica
        .remote_query("graph.outline", json!({}))
        .expect("rows");
    quiet("graph.outline", &rows);
    assert_eq!(rows, [row("open")]);
}

#[test]
fn a_relation_or_a_text_of_a_private_node_is_named_like_the_node() {
    let world = World::five();
    let names = |id: String| {
        world
            .door
            .names(
                SERVER,
                &world.source,
                &json!({"change": {"ops": [{"id": id}]}}),
                true,
            )
            .expect("known")
    };
    assert!(names(id("eopenprops")));
    assert!(names(id("nprops")) && names(id("props")));
    assert!(!names(id("eopenopen")) && !names(id("nopen")) && !names(id("nobody")));
}

#[test]
fn a_door_that_can_read_nothing_shows_no_file_that_can_hold_a_tag() {
    let world = World::five();
    world.named("picture", "picture.png", "folder", "bytes", false);
    let source = Door::unread().source(SERVER, &world.source);
    let rows = source
        .replica
        .query("SELECT name FROM files_entries WHERE kind = 'file'", &[])
        .expect("rows");
    assert_eq!(json!(rows), json!([{"name": "picture.png"}]));
}

#[test]
fn steady_retries_when_cache_advances_before_read() {
    use keeper_ports::{
        BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica, ReplicaError,
        ReplicaState, RowOp, RowWrites, RowsAt, Unit, UploadRefusal, WindowBase, WindowState,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    struct RacingReplica {
        inner: Arc<Tables>,
        door: Door,
        server: String,
        domain: String,
        raced: AtomicBool,
    }

    impl Replica for RacingReplica {
        fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
            self.inner.mutate(ops)
        }
        fn query(
            &self,
            sql: &str,
            params: &[Value],
        ) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
            self.inner.query(sql, params)
        }
        fn query_at(&self, sql: &str, params: &[Value]) -> Result<RowsAt, ReplicaError> {
            // When the caller runs its rewritten SELECT against files_entries for
            // the first time, simulate a concurrent thread mutating the replica
            // (marking `open` private) AND refreshing the door's cache to the new
            // revision BEFORE this read executes.
            if sql.contains("AS marker_race") && !self.raced.swap(true, Ordering::SeqCst) {
                self.inner.put(
                    "kg_tags",
                    json!({"id": id("tpriv"), "graph": DOMAIN, "text": "private"}),
                );
                self.inner.put(
                    "kg_nodes",
                    json!({"id": id("nopen"), "graph": DOMAIN, "kind": "Resource",
                        "title": "open", "properties": {}, "lifecycle": "active"}),
                );
                self.inner.put(
                    "kg_file_refs",
                    json!({"entry_id": id("open"), "graph": DOMAIN,
                        "node_id": id("nopen"), "node_kind": "Resource"}),
                );
                self.inner.put(
                    "kg_node_tags",
                    json!({"id": "open/priv", "graph": DOMAIN,
                        "node_id": id("nopen"), "tag_id": id("tpriv")}),
                );
                // Refresh the door's shared cache to the new revision!
                let source = Source {
                    database: self.domain.clone(),
                    replica: Arc::clone(&self.inner) as _,
                    actor: "ana".to_owned(),
                    client: "device".to_owned(),
                };
                let _ = self.door.leaves_out_nothing(&self.server, &source);
            }
            self.inner.query_at(sql, params)
        }
        fn query_covered(
            &self,
            sql: &str,
            params: &[Value],
            b: &WindowBase,
            u: &[String],
        ) -> Result<Covered, ReplicaError> {
            self.inner.query_covered(sql, params, b, u)
        }
        fn subscribe(&self, u: Unit) -> Result<(), ReplicaError> {
            self.inner.subscribe(u)
        }
        fn set_window(&self, b: &WindowBase, u: &[String]) -> Result<(), ReplicaError> {
            self.inner.set_window(b, u)
        }
        fn window_state(&self, b: &WindowBase) -> Result<WindowState, ReplicaError> {
            self.inner.window_state(b)
        }
        fn set_presence(&self, k: &str, d: Option<Value>) -> Result<(), ReplicaError> {
            self.inner.set_presence(k, d)
        }
        fn presence(&self, k: &str) -> Result<Vec<Peer>, ReplicaError> {
            self.inner.presence(k)
        }
        fn commit_with_blobs(
            &self,
            b: Vec<BlobBody>,
            o: Vec<RowOp>,
        ) -> Result<String, ReplicaError> {
            self.inner.commit_with_blobs(b, o)
        }
        fn fetch_blob(&self, b: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.fetch_blob(b)
        }
        fn cached_blob(&self, b: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.cached_blob(b)
        }
        fn delivery(&self, c: &str) -> Result<Delivery, ReplicaError> {
            self.inner.delivery(c)
        }
        fn row_writes(&self, t: &str, r: &str, f: Option<&str>) -> Result<RowWrites, ReplicaError> {
            self.inner.row_writes(t, r, f)
        }
        fn refused_commits(&self, t: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
            self.inner.refused_commits(t)
        }
        fn granted(&self, t: &str, v: &str) -> Result<Vec<String>, ReplicaError> {
            self.inner.granted(t, v)
        }
        fn revoked_units(&self, b: &WindowBase) -> Result<Vec<String>, ReplicaError> {
            self.inner.revoked_units(b)
        }
        fn upload_refusals(&self) -> Vec<UploadRefusal> {
            self.inner.upload_refusals()
        }
        fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
            self.inner.blob_cache_bytes()
        }
        fn mutate_superseding(
            &self,
            o: Vec<RowOp>,
            e: Vec<String>,
        ) -> Result<String, ReplicaError> {
            self.inner.mutate_superseding(o, e)
        }
        fn remote_query(
            &self,
            o: &str,
            p: Value,
        ) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
            self.inner.remote_query(o, p)
        }
        fn remote_command(
            &self,
            o: &str,
            r: &str,
            p: Value,
        ) -> Result<CommandResult, ReplicaError> {
            self.inner.remote_command(o, r, p)
        }
        fn sync_now(&self) {
            self.inner.sync_now()
        }
        fn state(&self) -> ReplicaState {
            self.inner.state()
        }
        fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
            self.inner.watch()
        }
        fn close(&self) {
            self.inner.close()
        }
        fn join(&self) -> bool {
            self.inner.join()
        }
    }

    let world = World::new();
    world.file("open", "root", OPEN, true);
    let racing = Arc::new(RacingReplica {
        inner: Arc::clone(&world.tables),
        door: world.door.clone(),
        server: SERVER.to_owned(),
        domain: DOMAIN.to_owned(),
        raced: AtomicBool::new(false),
    });
    let source = Source {
        database: DOMAIN.to_owned(),
        replica: racing,
        actor: "ana".to_owned(),
        client: "device".to_owned(),
    };
    let lesser = world.door.source(SERVER, &source);
    let rows = lesser
        .replica
        .query(
            "SELECT id, 1 AS marker_race FROM files_entries WHERE kind = 'file'",
            &[],
        )
        .expect("retried cleanly");
    assert!(
        rows.is_empty(),
        "stale hidden set must not serve newly private file: {rows:?}"
    );
}

#[test]
fn names_note_checks_dest_and_template_and_without_notes_adjusts_total() {
    let world = World::new();
    world.folder("secret", "root", "secret");
    world.node_of("secret", "Collection");
    world.tag("secret", "private");
    world.folder("templates", "root", "templates");
    world.named("privtpl", "priv.md", "templates", "#private\n", true);
    world.file("open", "root", OPEN, true);
    world.file("marked", "root", "Secret #private\n", true);

    let names = |input: Value, changes: bool| {
        world
            .door
            .names_note(
                SERVER,
                &world.source,
                crate::NoteVault {
                    drive: "notes",
                    subfolder: "",
                    default_template: None,
                },
                &input,
                changes,
            )
            .expect("names_note")
    };
    assert!(names(json!({"dest": "secret"}), true));
    assert!(names(json!({"dest": "secret/nested/sub"}), true));
    assert!(!names(json!({"dest": "public"}), true));
    assert!(names(json!({"template": "priv.md"}), true));
    assert!(names(json!({"template": "templates/priv.md"}), true));
    assert!(names(json!({"template": "secret/any.md"}), true));
    assert!(!names(json!({"template": "open.md"}), true));

    // A vault rooted in an initially empty private role subfolder refuses
    // writes even when neither `dest` nor `template` is passed.
    world.folder("emptypriv", "root", "SecretVault");
    world.node_of("emptypriv", "Collection");
    world.tag("emptypriv", "private");
    assert!(
        world
            .door
            .names_note(
                SERVER,
                &world.source,
                crate::NoteVault {
                    drive: "notes",
                    subfolder: "SecretVault",
                    default_template: None,
                },
                &json!({"title": "Hello"}),
                true,
            )
            .expect("names_note"),
        "write at initially empty private role subfolder must be refused"
    );
    assert!(
        world
            .door
            .names_note(
                SERVER,
                &world.source,
                crate::NoteVault {
                    drive: "notes",
                    subfolder: "SecretVault/Notes",
                    default_template: None,
                },
                &json!({"title": "Hello"}),
                true,
            )
            .expect("names_note"),
        "write under private ancestor role subfolder must be refused"
    );
    assert!(
        world
            .door
            .names_note(
                SERVER,
                &world.source,
                crate::NoteVault {
                    drive: "notes",
                    subfolder: "",
                    default_template: Some("priv.md"),
                },
                &json!({"title": "Hello"}),
                true,
            )
            .expect("names_note"),
        "write with private default_template must be refused"
    );
    assert!(
        world
            .door
            .notes_left_out(SERVER, &world.source, "notes", "SecretVault", &[""])
            .expect("left_out")
            .contains(""),
        "notes_left_out must flag vault root when role subfolder is private"
    );

    let page = json!({
        "vault": "v",
        "rows": [
            {"note": "m", "path": "marked.md", "title": "M"},
            {"note": "o", "path": "open.md", "title": "O"}
        ],
        "total": 2
    });
    let filtered = world
        .door
        .without_notes(SERVER, &world.source, "notes", "", page)
        .expect("without")
        .expect("page stays");
    assert_eq!(filtered["rows"].as_array().expect("rows").len(), 1);
    assert_eq!(filtered["rows"][0]["note"], "o");
    assert_eq!(filtered["total"], 1);
}

#[test]
fn same_panel_shaped_payload_uses_filename_role_across_entries_and_history() {
    let world = World::new();
    let payload = r##"{"format":1,"panel_id":"p1","tags":["work"],"meta":{"tags":["private"]},"body":"#private"}"##;
    let cid = content_id(payload.as_bytes());
    world.named("p_panel", "x.panel.json", "root", payload, true);
    world.named("p_md", "note.md", "root", payload, true);
    world.named("p_htm", "page.htm", "root", payload, true);
    world.named("p_manifest", "manifest.json", "root", payload, true);
    world.named("p_rec", "recording.json", "root", payload, true);

    assert!(world.sees("p_panel"), "saved panel stays open");
    for name in ["p_md", "p_htm", "p_manifest", "p_rec"] {
        assert!(!world.sees(name), "{name} must stay private");
    }

    // Historical ops on an open file whose earlier content was the same
    // panel-shaped payload must respect each filename role too.
    world.named("hist_md", "hist.md", "root", OPEN, true);
    world.named(
        "hist_panel",
        "hist.panel.json",
        "root",
        r#"{"format":1,"panel_id":"p2","tags":["work"]}"#,
        true,
    );
    world.tables.put(
        "files_event_ops",
        json!({"id": "op_md", "event_id": "e1", "ordinal": 0, "entity_type": "entry",
            "entity_id": id("hist_md"), "operation": "replace", "after_content_id": cid}),
    );
    world.tables.put(
        "files_event_ops",
        json!({"id": "op_panel", "event_id": "e2", "ordinal": 0, "entity_type": "entry",
            "entity_id": id("hist_panel"), "operation": "replace", "after_content_id": cid}),
    );
    assert_eq!(world.ids("files_event_ops"), ["op_panel"]);
}

#[test]
fn evidence_snapshot_filtering_removes_private_nodes_and_linked_files_consistently() {
    let world = World::five();
    // Mark `nfolder` as model-generated so it enters `hidden.veiled`.
    world.tables.run(&format!(
        "UPDATE kg_nodes SET properties = '{{\"okf:generator\":\"model\"}}' WHERE id = '{}'",
        id("nfolder")
    ));
    // Snapshot-only ids not present in local replica, plus locally-private and veiled ids.
    let snap_open_node = id("snapopennode");
    let snap_priv_node = id("snapprivnode");
    let snap_child_node = id("snapchildnode");
    let snap_open_entry = id("snapopenentry");
    let snap_priv_entry = id("snappriventry");
    let local_priv_entry = id("props");
    let local_priv_node = id("nprops");
    let veiled_folder = id("nfolder");

    let snapshot = json!({
        "version": 1,
        "domain": DOMAIN,
        "revision": "0".repeat(64),
        "partition": "default",
        "profile": "v1",
        "query_enabled": false,
        "max_tokens": 512,
        "graph": {
            "domain": DOMAIN,
            "revision": "00000000-0000-4000-8000-000000000001",
            "nodes": [
                {"id": snap_open_node, "revision": "1", "kind": "Resource", "title": "Open", "description": "Safe", "tags": ["work"]},
                {"id": snap_priv_node, "revision": "1", "kind": "Collection", "title": "Snap Secret", "description": "Secret", "tags": ["private"]},
                {"id": snap_child_node, "revision": "1", "kind": "Resource", "title": "Child", "description": "Inside secret", "tags": []},
                {"id": veiled_folder, "revision": "1", "kind": "Collection", "title": "Folder", "description": "Derived from private", "tags": []}
            ],
            "edges": [
                {"id": id("e1"), "revision": "1", "from_id": snap_priv_node, "to_id": snap_child_node, "type": "contains"},
                {"id": id("e2"), "revision": "1", "from_id": veiled_folder, "to_id": snap_open_node, "type": "contains"}
            ],
            "vocabulary": []
        },
        "files": [
            {"entry_id": snap_open_entry, "node_id": snap_open_node, "source": {"excerpt": "Open text"}, "manifest": {}},
            {"entry_id": snap_priv_entry, "node_id": snap_priv_node, "source": {"excerpt": "Unmarked excerpt linked to private node"}, "manifest": {}},
            {"entry_id": local_priv_entry, "node_id": local_priv_node, "source": {"excerpt": "Open looking"}, "manifest": {}}
        ],
        "memories": [
            {"citation": {"entry_id": snap_priv_entry, "revision": "1", "content_id": "sha256:aaa", "byte_start": 0, "byte_end": 4}}
        ]
    });

    *world.tables.remote.lock().expect("remote") =
        vec![snapshot.as_object().expect("snapshot object").clone()];
    let rows = world
        .lesser()
        .replica
        .remote_query("context.evidence_snapshot", json!({}))
        .expect("filtered snapshot");
    assert_eq!(rows.len(), 1);
    let filtered = &rows[0];
    let nodes = filtered["graph"]["nodes"].as_array().expect("nodes");
    let node_ids: Vec<&str> = nodes
        .iter()
        .filter_map(|n| n.get("id").and_then(Value::as_str))
        .collect();
    assert_eq!(
        node_ids,
        vec![snap_open_node.as_str(), veiled_folder.as_str()]
    );
    assert!(
        nodes[1]["description"].is_null(),
        "veiled folder description must be nulled"
    );
    let edges = filtered["graph"]["edges"].as_array().expect("edges");
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0]["id"], id("e2"));
    let files = filtered["files"].as_array().expect("files");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["entry_id"], snap_open_entry);
    assert!(
        !filtered.contains_key("memories"),
        "empty memories array must be removed to preserve Snapshot round-trip"
    );
}

#[test]
fn recording_manifest_and_saved_panel_and_htm_are_filtered_in_replica() {
    let world = World::new();
    world.folder("rec", "root", "2026-12-26 Call");
    world.named(
        "recman",
        "manifest.json",
        "rec",
        r#"{"title":"Call","meta":{"tags":["private"]}}"#,
        true,
    );
    world.named("recaudio", "audio.m4a", "rec", "audio", true);
    world.named("rectx", "transcript.md", "rec", "Open words.\n", true);

    world.named(
        "panelopen",
        "dash.panel.json",
        "root",
        r#"{"format":1,"panel_id":"p1","tags":["work"],"state":{"tags":["private"]}}"#,
        true,
    );
    world.named(
        "panelpriv",
        "secret.panel (2).json",
        "root",
        r#"{"format":1,"panel_id":"p2","tags":["private"],"state":{}}"#,
        true,
    );
    world.named("panelbad", "broken.panel.json", "root", "not json", true);
    world.named("htmpriv", "page.htm", "root", "<p>#private</p>", true);
    world.named("htmopen", "open.htm", "root", "<p>Hello</p>", true);

    assert!(!world.sees("rec"));
    assert!(!world.sees("recman"));
    assert!(!world.sees("recaudio"));
    assert!(!world.sees("rectx"));
    assert!(world.sees("panelopen"));
    assert!(!world.sees("panelpriv"));
    assert!(!world.sees("panelbad"));
    assert!(!world.sees("htmpriv"));
    assert!(world.sees("htmopen"));
}

/// Replica wrapper serving contract-accurate `files.history` pages (`scanned_through =
/// max(after, head_seq)` on short pages) with switches to simulate server rollback,
/// divergent event IDs at the same sequence, restore between multi-page refresh pages,
/// malformed initial cursors, and an empty/missing refresh response.
struct ScriptedHistoryReplica {
    tables: Arc<Tables>,
    events: Mutex<Vec<Value>>,
    head_seq: Mutex<u128>,
    /// When `true`, refresh queries (`limit == 100` with `entity_id` filter) return `Ok(vec![])`.
    empty_refresh: Mutex<bool>,
    /// Recorded `after` cursors for refresh queries (`limit == 100` with `entity_id` filter).
    trace: Mutex<Vec<u128>>,
    /// Optional server state `(head_seq, events)` swapped in right before the 2nd refresh page.
    restore_on_second_page: Mutex<Option<(u128, Vec<Value>)>>,
    /// When `true`, a `limit == 49` request returns a truncated page with `scanned_through = "9"`.
    malformed_limit_49: Mutex<bool>,
}

impl keeper_ports::Replica for ScriptedHistoryReplica {
    fn mutate(&self, ops: Vec<keeper_ports::RowOp>) -> Result<String, keeper_ports::ReplicaError> {
        self.tables.mutate(ops)
    }

    fn query(
        &self,
        sql: &str,
        params: &[Value],
    ) -> Result<Vec<Map<String, Value>>, keeper_ports::ReplicaError> {
        self.tables.query(sql, params)
    }

    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<keeper_ports::Covered, keeper_ports::ReplicaError> {
        self.tables.query_covered(sql, params, base, units)
    }

    fn subscribe(&self, unit: keeper_ports::Unit) -> Result<(), keeper_ports::ReplicaError> {
        self.tables.subscribe(unit)
    }

    fn set_window(
        &self,
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<(), keeper_ports::ReplicaError> {
        self.tables.set_window(base, units)
    }

    fn window_state(
        &self,
        base: &keeper_ports::WindowBase,
    ) -> Result<keeper_ports::WindowState, keeper_ports::ReplicaError> {
        self.tables.window_state(base)
    }

    fn set_presence(
        &self,
        scope_key: &str,
        doc: Option<Value>,
    ) -> Result<(), keeper_ports::ReplicaError> {
        self.tables.set_presence(scope_key, doc)
    }

    fn presence(
        &self,
        scope_key: &str,
    ) -> Result<Vec<keeper_ports::Peer>, keeper_ports::ReplicaError> {
        self.tables.presence(scope_key)
    }

    fn commit_with_blobs(
        &self,
        blobs: Vec<keeper_ports::BlobBody>,
        ops: Vec<keeper_ports::RowOp>,
    ) -> Result<String, keeper_ports::ReplicaError> {
        self.tables.commit_with_blobs(blobs, ops)
    }

    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
        self.tables.fetch_blob(blob)
    }

    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
        self.tables.cached_blob(blob)
    }

    fn delivery(
        &self,
        commit_id: &str,
    ) -> Result<keeper_ports::Delivery, keeper_ports::ReplicaError> {
        self.tables.delivery(commit_id)
    }

    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<keeper_ports::RowWrites, keeper_ports::ReplicaError> {
        self.tables.row_writes(table, row_id, field)
    }

    fn refused_commits(
        &self,
        table: &str,
    ) -> Result<Vec<keeper_ports::RefusedCommit>, keeper_ports::ReplicaError> {
        self.tables.refused_commits(table)
    }

    fn granted(
        &self,
        table: &str,
        variable: &str,
    ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
        self.tables.granted(table, variable)
    }

    fn revoked_units(
        &self,
        base: &keeper_ports::WindowBase,
    ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
        self.tables.revoked_units(base)
    }

    fn upload_refusals(&self) -> Vec<keeper_ports::UploadRefusal> {
        self.tables.upload_refusals()
    }

    fn blob_cache_bytes(&self) -> Result<u64, keeper_ports::ReplicaError> {
        self.tables.blob_cache_bytes()
    }

    fn mutate_superseding(
        &self,
        ops: Vec<keeper_ports::RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, keeper_ports::ReplicaError> {
        self.tables.mutate_superseding(ops, earlier)
    }

    fn remote_query(
        &self,
        name: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, keeper_ports::ReplicaError> {
        if name != "files.history" {
            return self.tables.remote_query(name, params);
        }
        let after = params
            .get("after")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u128>().ok())
            .unwrap_or(0);
        let limit = params
            .get("limit")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(100);
        let entity_filter = params
            .get("filter")
            .and_then(|f| f.get("entity_id"))
            .and_then(Value::as_str);
        if limit == 100 && entity_filter.is_some() {
            let mut trace = self.trace.lock().expect("trace");
            trace.push(after);
            if trace.len() == 2 {
                if let Some((head, events)) =
                    self.restore_on_second_page.lock().expect("restore").take()
                {
                    *self.events.lock().expect("restored") = events;
                    *self.head_seq.lock().expect("restored") = head;
                }
            }
        }
        if *self.empty_refresh.lock().expect("empty") && limit == 100 && entity_filter.is_some() {
            return Ok(Vec::new());
        }
        let all = self.events.lock().expect("events").clone();
        let mut matched: Vec<Value> = all
            .into_iter()
            .filter(|item| {
                let seq = item["event"]["seq"]
                    .as_str()
                    .and_then(|s| s.parse::<u128>().ok())
                    .unwrap_or(0);
                if seq <= after {
                    return false;
                }
                entity_filter.is_none_or(|eid| {
                    item["ops"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|op| op["entity_id"].as_str() == Some(eid))
                })
            })
            .collect();
        matched.truncate(limit);
        let head = *self.head_seq.lock().expect("head");
        let scanned_through = if *self.malformed_limit_49.lock().expect("malformed") && limit == 49
        {
            matched.retain(|e| e["event"]["seq"] == "10" || e["event"]["seq"] == "13");
            "9".to_owned()
        } else if matched.len() == limit {
            matched
                .last()
                .and_then(|i| i["event"]["seq"].as_str())
                .map_or_else(|| after.to_string(), str::to_owned)
        } else {
            after.max(head).to_string()
        };
        let mut row = Map::new();
        row.insert("events".to_owned(), Value::Array(matched));
        row.insert("scanned_through".to_owned(), Value::String(scanned_through));
        Ok(vec![row])
    }

    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<keeper_ports::CommandResult, keeper_ports::ReplicaError> {
        self.tables.remote_command(operation_id, request_id, params)
    }

    fn sync_now(&self) {
        self.tables.sync_now();
    }

    fn caught_up(&self, gives_up: &dyn Fn() -> bool) -> Result<bool, keeper_ports::ReplicaError> {
        self.tables.caught_up(gives_up)
    }

    fn state(&self) -> keeper_ports::ReplicaState {
        self.tables.state()
    }

    fn watch(&self) -> tokio::sync::watch::Receiver<keeper_ports::ReplicaState> {
        self.tables.watch()
    }

    fn close(&self) {
        self.tables.close();
    }

    fn join(&self) -> bool {
        self.tables.join()
    }
}

/// Wraps ops into a contract-faithful 25-field `files.history` event item and
/// stamps matching `event_id`, sequential `ordinal`, and `id = "<event_id>/<ordinal>"`
/// onto ops that still carry the placeholder template event id.
fn history_ev(seq: u128, event_id: &str, mut ops: Value) -> Value {
    let op_count = ops.as_array().map_or(1, |arr| arr.len().max(1));
    if let Some(arr) = ops.as_array_mut() {
        for (idx, op) in arr.iter_mut().enumerate() {
            if let Some(map) = op.as_object_mut() {
                if map.get("event_id").and_then(Value::as_str) == Some("01OP0000000000000000000000")
                {
                    map.insert("event_id".to_owned(), json!(event_id));
                    map.insert("ordinal".to_owned(), json!(idx));
                    map.insert("id".to_owned(), json!(format!("{event_id}/{idx}")));
                }
            }
        }
    }
    let last_review_av = ops
        .as_array()
        .and_then(|arr| arr.last())
        .filter(|op| op.get("entity_type").and_then(Value::as_str) == Some("review"))
        .and_then(|op| op.get("after_value"));
    let (descriptor, reverses_event_id) = match last_review_av
        .and_then(|av| av.get("kind"))
        .and_then(Value::as_str)
    {
        Some("acknowledgement") => ("files.acknowledge", Value::Null),
        Some("reversal") => (
            "files.reverse",
            last_review_av
                .and_then(|av| av.get("target_event_id"))
                .cloned()
                .unwrap_or(Value::Null),
        ),
        _ => ("files.change", Value::Null),
    };
    let actor_id = last_review_av
        .and_then(|av| av.get("reviewer_actor"))
        .and_then(Value::as_str)
        .unwrap_or("person:ana");
    json!({
        "event": {
            "id": event_id,
            "domain": DOMAIN,
            "seq": seq.to_string(),
            "page_key": "mine/2025-11",
            "descriptor": descriptor,
            "request_id": "01J0000000000000000000REQ1",
            "request_digest": "1".repeat(64),
            "actor_id": actor_id,
            "client_id": "device",
            "origin_class": "human",
            "origin_actor": null,
            "origin_chain": null,
            "context_id": null,
            "approval_id": null,
            "approval_basis": {"basis": "direct"},
            "proposal_id": null,
            "change_set_id": null,
            "job_id": null,
            "job_ordinal": null,
            "job_attempt_id": null,
            "reverses_event_id": reverses_event_id,
            "event_time_ms": null,
            "recorded_at_ms": 1_795_478_400_000_i64,
            "op_count": op_count,
            "delta_digest": "2".repeat(64)
        },
        "ops": ops
    })
}

/// Decision-15 contract-faithful file `create` op helper for history tests.
fn op_create_file(eid: &str, parent: &str, name: &str, cid: &str, size: usize) -> Value {
    json!({
        "id": "01OP0000000000000000000000/0",
        "domain": DOMAIN,
        "event_id": "01OP0000000000000000000000",
        "ordinal": 0,
        "page_key": "mine/2025-11",
        "entity_type": "entry",
        "entity_id": eid,
        "operation": "create",
        "before_revision": null,
        "after_revision": "1",
        "before_value": null,
        "after_value": {
            "kind": "file",
            "drive_key": "mine/notes",
            "parent_id": parent,
            "name": name,
            "name_fold": name.to_ascii_lowercase(),
            "content_id": cid,
            "size": size,
            "media_type": "application/octet-stream",
            "mtime_ms": null,
            "mode": "normal",
            "lifecycle": "live",
        },
        "before_content_id": null,
        "after_content_id": cid,
    })
}

/// Decision-15 contract-faithful ordinary file `move` op helper for history tests.
fn op_move_file(
    eid: &str,
    parent: &str,
    before_rev: u128,
    after_rev: u128,
    before_name: &str,
    after_name: &str,
    cid: &str,
) -> Value {
    json!({
        "id": "01OP0000000000000000000000/0",
        "domain": DOMAIN,
        "event_id": "01OP0000000000000000000000",
        "ordinal": 0,
        "page_key": "mine/2025-11",
        "entity_type": "entry",
        "entity_id": eid,
        "operation": "move",
        "before_revision": before_rev.to_string(),
        "after_revision": after_rev.to_string(),
        "before_value": {
            "parent_id": parent,
            "name": before_name,
            "name_fold": before_name.to_ascii_lowercase(),
        },
        "after_value": {
            "parent_id": parent,
            "name": after_name,
            "name_fold": after_name.to_ascii_lowercase(),
        },
        "before_content_id": cid,
        "after_content_id": cid,
    })
}

/// Decision-15 contract-faithful file `delete` op helper for history tests.
fn op_delete_file(eid: &str, before_rev: u128, cid: &str) -> Value {
    json!({
        "id": "01OP0000000000000000000000/0",
        "domain": DOMAIN,
        "event_id": "01OP0000000000000000000000",
        "ordinal": 0,
        "page_key": "mine/2025-11",
        "entity_type": "entry",
        "entity_id": eid,
        "operation": "delete",
        "before_revision": before_rev.to_string(),
        "after_revision": (before_rev + 1).to_string(),
        "before_value": {"lifecycle": "live"},
        "after_value": {"lifecycle": "deleted"},
        "before_content_id": cid,
        "after_content_id": cid,
    })
}

/// Decision-15 contract-faithful file `replace` op helper for history tests.
#[allow(clippy::too_many_arguments)]
fn op_replace_file(
    eid: &str,
    before_rev: u128,
    after_rev: u128,
    before_cid: &str,
    before_size: usize,
    after_cid: &str,
    after_size: usize,
) -> Value {
    json!({
        "id": "01OP0000000000000000000000/0",
        "domain": DOMAIN,
        "event_id": "01OP0000000000000000000000",
        "ordinal": 0,
        "page_key": "mine/2025-11",
        "entity_type": "entry",
        "entity_id": eid,
        "operation": "replace",
        "before_revision": before_rev.to_string(),
        "after_revision": after_rev.to_string(),
        "before_value": {
            "content_id": before_cid,
            "size": before_size,
            "mtime_ms": null,
        },
        "after_value": {
            "content_id": after_cid,
            "size": after_size,
            "mtime_ms": null,
        },
        "before_content_id": before_cid,
        "after_content_id": after_cid,
    })
}

#[test]
fn history_cache_rebuilds_on_sequence_rollback_and_fails_closed_on_empty_refresh() {
    let tables = held();
    let shelf = Arc::new(Shelf::default());
    let door = Door::new(None, shelf.clone());

    let root = id("root");
    let eid = id("restored");
    let priv_bytes = b"Secret after restore #private\n";
    let open_bin = b"\x89PNG\r\n\x1a\nopen";
    let priv_cid = content_id(priv_bytes);
    let open_cid = content_id(open_bin);
    shelf
        .here
        .lock()
        .expect("here")
        .insert(priv_cid.clone(), priv_bytes.to_vec());
    shelf
        .here
        .lock()
        .expect("here")
        .insert(open_cid.clone(), open_bin.to_vec());

    tables.put(
        "files_entries",
        json!({"id": root, "parent_id": root, "name": "notes", "kind": "dir",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live"}),
    );
    tables.put(
        "files_entries",
        json!({"id": eid, "parent_id": root, "name": "a.bin", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": open_cid, "size": open_bin.len()}),
    );

    let ev = history_ev;

    // Phase 1: server is at seq 99 where `eid` only ever had binary name `a.bin`.
    let replica = Arc::new(ScriptedHistoryReplica {
        tables: tables.clone(),
        events: Mutex::new(vec![
            ev(
                10,
                "01EV0000000000000000000010",
                json!([op_create_file(
                    &eid,
                    &root,
                    "a.bin",
                    &priv_cid,
                    priv_bytes.len()
                )]),
            ),
            ev(
                99,
                "01EV0000000000000000000099",
                json!([op_replace_file(
                    &eid,
                    1,
                    2,
                    &priv_cid,
                    priv_bytes.len(),
                    &open_cid,
                    open_bin.len(),
                )]),
            ),
        ]),
        head_seq: Mutex::new(99),
        empty_refresh: Mutex::new(false),
        trace: Mutex::new(Vec::new()),
        restore_on_second_page: Mutex::new(None),
        malformed_limit_49: Mutex::new(false),
    });
    let source = Source {
        database: DOMAIN.to_owned(),
        replica: replica.clone(),
        actor: "ana".to_owned(),
        client: "device".to_owned(),
    };
    let lesser = door.source(SERVER, &source);

    // Warm the history cache at seq 99 (`a.bin` only -> rev 1 visible).
    let warm = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": eid}}),
        )
        .expect("warm");
    assert!(
        Value::Array(warm.into_iter().map(Value::Object).collect())
            .to_string()
            .contains(&priv_cid),
        "before restore, binary-only history shows rev 1"
    );

    // Phase 2: simulate server restore to head_seq = 4 where `priv_cid` WAS named `a.md`
    // at seq 2 before being renamed to `a.bin` (seq 3) and replaced with `open_cid` (seq 4).
    // Under the contract (`scanned_through = max(after, head_seq)`), querying `after: "99"`
    // would return `events: [], scanned_through: "99"`. Anchor check must detect rollback.
    *replica.events.lock().expect("events") = vec![
        ev(
            1,
            "01RS0000000000000000000001",
            json!([op_create_file(
                &eid,
                &root,
                "a.bin",
                &priv_cid,
                priv_bytes.len()
            )]),
        ),
        ev(
            2,
            "01RS0000000000000000000002",
            json!([op_move_file(&eid, &root, 1, 2, "a.bin", "a.md", &priv_cid)]),
        ),
        ev(
            3,
            "01RS0000000000000000000003",
            json!([op_move_file(&eid, &root, 2, 3, "a.md", "a.bin", &priv_cid)]),
        ),
        ev(
            4,
            "01RS0000000000000000000004",
            json!([op_replace_file(
                &eid,
                3,
                4,
                &priv_cid,
                priv_bytes.len(),
                &open_cid,
                open_bin.len(),
            )]),
        ),
    ];
    *replica.head_seq.lock().expect("head") = 4;

    // Ask for an early paginated slice (`limit: 2`), forcing cache refresh.
    let after_rollback = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 2, "filter": {"entity_id": eid}}),
        )
        .expect("after rollback");
    let rolled_json = Value::Array(after_rollback.into_iter().map(Value::Object).collect());
    assert!(
        !rolled_json.to_string().contains(&priv_cid),
        "restored history with seq 4 < cached seq 99 must rebuild and hide private content: {rolled_json}"
    );
    assert!(
        rolled_json[0]["events"]
            .as_array()
            .expect("events")
            .is_empty(),
        "events 1 and 2 of restored history both carry private content and must be omitted: {rolled_json}"
    );

    // Phase 3: simulate divergent event ID at the exact same sequence 4 (restored + regrown).
    let fresh_priv = b"Divergent secret #private\n";
    let fresh_priv_cid = content_id(fresh_priv);
    shelf
        .here
        .lock()
        .expect("here")
        .insert(fresh_priv_cid.clone(), fresh_priv.to_vec());
    *replica.events.lock().expect("events") = vec![
        ev(
            1,
            "01DV0000000000000000000001",
            json!([op_create_file(
                &eid,
                &root,
                "a.md",
                &fresh_priv_cid,
                fresh_priv.len()
            )]),
        ),
        ev(
            2,
            "01DV0000000000000000000002",
            json!([op_move_file(
                &eid,
                &root,
                1,
                2,
                "a.md",
                "a.bin",
                &fresh_priv_cid
            )]),
        ),
        ev(
            4,
            "01DV0000000000000000000004",
            json!([op_replace_file(
                &eid,
                2,
                3,
                &fresh_priv_cid,
                fresh_priv.len(),
                &open_cid,
                open_bin.len(),
            )]),
        ),
    ];
    let after_diverge = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 1, "filter": {"entity_id": eid}}),
        )
        .expect("after diverge");
    let diverge_json = Value::Array(after_diverge.into_iter().map(Value::Object).collect());
    assert!(
        !diverge_json.to_string().contains(&fresh_priv_cid),
        "divergent event ID at same seq 4 must trigger rebuild and hide private content: {diverge_json}"
    );

    // Phase 4: warm cache with an open binary entry, then make refresh return `Ok(vec![])`.
    // Must fail closed (`incomplete = true`) and withhold ops rather than serving stale cache.
    let open_only = id("openonly");
    let open_only_bin = b"\x89PNG\r\n\x1a\nb-open";
    let open_only_cid = content_id(open_only_bin);
    shelf
        .here
        .lock()
        .expect("here")
        .insert(open_only_cid.clone(), open_only_bin.to_vec());
    tables.put(
        "files_entries",
        json!({"id": open_only, "parent_id": root, "name": "b.bin", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": open_only_cid, "size": open_only_bin.len()}),
    );
    *replica.events.lock().expect("events") = vec![
        ev(
            1,
            "01OP0000000000000000000001",
            json!([op_create_file(
                &open_only,
                &root,
                "b.bin",
                &open_only_cid,
                open_only_bin.len()
            )]),
        ),
        ev(
            2,
            "01OP0000000000000000000002",
            json!([op_replace_file(
                &open_only,
                1,
                2,
                &open_only_cid,
                open_only_bin.len(),
                &open_only_cid,
                open_only_bin.len(),
            )]),
        ),
    ];
    *replica.head_seq.lock().expect("head") = 2;
    let open_warm = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": open_only}}),
        )
        .expect("open warm");
    assert_eq!(open_warm[0]["events"].as_array().expect("events").len(), 2);

    *replica.empty_refresh.lock().expect("empty") = true;
    let empty_refresh = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 1, "filter": {"entity_id": open_only}}),
        )
        .expect("empty refresh");
    assert!(
        empty_refresh[0]["events"]
            .as_array()
            .expect("events")
            .is_empty(),
        "empty refresh page must mark replay incomplete and withhold history: {empty_refresh:?}"
    );

    // Once valid pages return again, the evicted entry recovers cleanly.
    *replica.empty_refresh.lock().expect("empty") = false;
    let recovered = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 1, "filter": {"entity_id": open_only}}),
        )
        .expect("recovered");
    assert_eq!(
        recovered[0]["events"].as_array().expect("events").len(),
        1,
        "valid refresh after empty response must recover open history"
    );
}

#[test]
fn history_cache_anchors_multi_page_refreshes_and_rejects_malformed_initial_pages() {
    let run_case = |restore_mid_refresh: bool, malformed_initial: bool, extra_moves: u128| {
        let tables = held();
        let shelf = Arc::new(Shelf::default());
        let door = Door::new(None, shelf.clone());

        let root = id("root");
        let eid = id("multipage");
        let priv_bytes = b"Secret across pages #private\n";
        let open_bin = b"\x89PNG\r\n\x1a\nopen-mp";
        let priv_cid = content_id(priv_bytes);
        let open_cid = content_id(open_bin);
        shelf
            .here
            .lock()
            .expect("here")
            .insert(priv_cid.clone(), priv_bytes.to_vec());
        shelf
            .here
            .lock()
            .expect("here")
            .insert(open_cid.clone(), open_bin.to_vec());

        tables.put(
            "files_entries",
            json!({"id": root, "parent_id": root, "name": "notes", "kind": "dir",
                "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live"}),
        );
        tables.put(
            "files_entries",
            json!({"id": eid, "parent_id": root, "name": "a.bin", "kind": "file",
                "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
                "content_id": open_cid, "size": open_bin.len()}),
        );

        let ev = history_ev;
        let initial_ev = ev(
            10,
            "01MP0000000000000000000010",
            json!([op_create_file(
                &eid,
                &root,
                "a.bin",
                &priv_cid,
                priv_bytes.len()
            )]),
        );

        let make_branch = |moves: u128, tag: &str| {
            let mut events = vec![initial_ev.clone()];
            let mut name = "a.bin".to_owned();
            for i in 1..=moves {
                let next = if i == moves - 1 {
                    "a.md".to_owned()
                } else if i == moves {
                    "a.bin".to_owned()
                } else {
                    format!("a{i}.bin")
                };
                events.push(ev(
                    10 + i,
                    &id(&format!("{tag}{i}")),
                    json!([op_move_file(&eid, &root, i, i + 1, &name, &next, &priv_cid)]),
                ));
                name = next;
            }
            events.push(ev(
                11 + moves,
                &id(&format!("{tag}END")),
                json!([op_replace_file(
                    &eid,
                    moves + 1,
                    moves + 2,
                    &priv_cid,
                    priv_bytes.len(),
                    &open_cid,
                    open_bin.len(),
                )]),
            ));
            (11 + moves, events)
        };

        let replica = Arc::new(ScriptedHistoryReplica {
            tables: tables.clone(),
            events: Mutex::new(vec![initial_ev.clone()]),
            head_seq: Mutex::new(10),
            empty_refresh: Mutex::new(false),
            trace: Mutex::new(Vec::new()),
            restore_on_second_page: Mutex::new(None),
            malformed_limit_49: Mutex::new(malformed_initial),
        });
        let source = Source {
            database: DOMAIN.to_owned(),
            replica: replica.clone(),
            actor: "ana".to_owned(),
            client: "device".to_owned(),
        };
        let lesser = door.source(SERVER, &source);

        let query = |limit: u32| {
            let rows = lesser
                .replica
                .remote_query(
                    "files.history",
                    json!({"version": 1, "after": "0", "limit": limit, "filter": {"entity_id": eid}}),
                )
                .expect("query");
            rows.first()
                .and_then(|r| r.get("events"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };

        // Warm cache at seq 10 (binary-only so far).
        assert_eq!(query(50).len(), 1);

        let shorter = make_branch(2, "B");
        if restore_mid_refresh {
            *replica.restore_on_second_page.lock().expect("restore") = Some(shorter.clone());
        }
        let (head, events) = if malformed_initial {
            shorter
        } else {
            make_branch(extra_moves, "A")
        };
        *replica.events.lock().expect("events") = events;
        *replica.head_seq.lock().expect("head") = head;

        if malformed_initial {
            // Malformed short initial page (events 10 & 13 with scanned_through = "9") must
            // NOT populate the cache; filtering falls back to live validated refresh and hides rev 1.
            let bad = query(49);
            assert!(
                !Value::Array(bad).to_string().contains(&priv_cid),
                "malformed short initial page must not leak rev 1"
            );
        }

        let page = query(1);
        let trace = replica.trace.lock().expect("trace").clone();
        assert!(
            page.is_empty(),
            "rev 1 must be hidden (restore={restore_mid_refresh}, malformed={malformed_initial}, moves={extra_moves}), got {page:?}, trace={trace:?}"
        );
        trace
    };

    // Multi-page stable refresh (103 events: page 1 after=9 -> 10..=109, page 2 after=108 -> 109..=112).
    assert_eq!(run_case(false, false, 101), vec![9, 108]);
    // Exact full page (100 events: page 1 after=9 -> 10..=109, page 2 after=108 -> [109]).
    assert_eq!(run_case(false, false, 98), vec![9, 108]);
    // Restore between page 1 and page 2: page 2 at after=108 misses anchor 109 -> restarts at 0.
    assert_eq!(run_case(true, false, 101), vec![9, 108, 0]);
    // Pagination cap (64 full pages without finishing): fails closed and hides rev 1.
    assert_eq!(run_case(false, false, 6398).len(), 64);
    // Malformed initial short page (scanned_through < last event): does not poison cache;
    // falls back to live refresh (after=9 -> caches seq 13), then next query verifies anchor 13 (after=12).
    assert_eq!(run_case(false, true, 2), vec![9, 12]);
}

/// The files `f0` to `f<many - 1>`, each made and changed once, none of their texts here, and the page of
/// the server's history that has all of it. The files in `private` have the mark in both texts.
fn many_changed(world: &World, many: usize, private: &[usize]) -> Row {
    world.folder("docs", "root", "Docs");
    let mut events = vec![];
    for n in 0..many {
        let (name, eid) = (format!("f{n}"), id(&format!("f{n}")));
        let mark = if private.contains(&n) {
            " #private"
        } else {
            ""
        };
        let (before, now) = (format!("Old {n}{mark}\n"), format!("New {n}{mark}\n"));
        world.named(&name, &format!("{name}.md"), "docs", &now, false);
        let (old, new) = (content_id(before.as_bytes()), content_id(now.as_bytes()));
        let mut there = world.shelf.there.lock().expect("there");
        there.insert(old.clone(), before.clone().into_bytes());
        drop(there);
        let made = op_create_file(&eid, &id("docs"), &format!("{name}.md"), &old, before.len());
        let changed = op_replace_file(&eid, 1, 2, &old, before.len(), &new, now.len());
        for op in [made, changed] {
            let seq = events.len() as u128 + 1;
            events.push(history_ev(seq, &id(&format!("ev{seq}")), json!([op])));
        }
    }
    let through = events.len().to_string();
    let page = json!({"events": events, "scanned_through": through});
    page.as_object().cloned().expect("page")
}

/// The numbers of the events `door` tells of `page`, asked for by `operation`.
fn told_of(door: &Door, world: &World, operation: &str, page: &Row) -> Vec<usize> {
    *world.tables.remote.lock().expect("remote") = vec![page.clone()];
    let asked = json!({"version": 1, "after": "0", "limit": 100, "filter": {}});
    let lesser = door.source(SERVER, &world.source);
    let rows = lesser.replica.remote_query(operation, asked);
    let rows = rows.expect("an answer");
    let events = rows[0]["events"].as_array().expect("events").iter();
    events
        .map(|event| {
            let seq = event["event"]["seq"].as_str().expect("seq");
            seq.parse().expect("a number")
        })
        .collect()
}

/// A one-shot command has read nothing yet. The page of the history it asks for is told whole all the
/// same but for what is private: every file it names is read first, the ones with an older text too. So
/// is what nobody has reviewed.
#[test]
fn a_page_of_events_has_every_open_file_at_the_first_call() {
    for operation in ["files.history", "files.unreviewed"] {
        let world = World::new();
        let page = many_changed(&world, 12, &[5]);
        let open: Vec<usize> = (1..=24).filter(|seq| ![11, 12].contains(seq)).collect();
        assert_eq!(
            told_of(&world.door, &world, operation, &page),
            open,
            "{operation}"
        );
        // Nothing is fetched twice, and of the private file not more than says that it is.
        let fetched = world.shelf.fetched.load(Ordering::SeqCst);
        assert!((23..=24).contains(&fetched), "{operation}: {fetched}");
        assert_eq!(
            told_of(&world.door, &world, operation, &page),
            open,
            "{operation}"
        );
        assert_eq!(world.shelf.fetched.load(Ordering::SeqCst), fetched);
    }
}

/// Texts the server has no longer keep their own files out of the page, and no other, however many of
/// them come first.
#[test]
fn a_text_that_is_gone_keeps_no_other_file_out_of_the_page() {
    // Each is asked for once in an answer, whatever the page needs it for. The older texts of a file
    // whose own is gone are of use to what nobody has reviewed alone.
    for (operation, at_first, again) in [("files.history", 20, 4), ("files.unreviewed", 24, 8)] {
        let world = World::new();
        let page = many_changed(&world, 12, &[]);
        for n in 0..4 {
            for text in [format!("Old {n}\n"), format!("New {n}\n")] {
                let mut there = world.shelf.there.lock().expect("there");
                there.remove(&content_id(text.as_bytes()));
            }
        }
        let left: Vec<usize> = (9..=24).collect();
        for asked in [at_first, at_first + again] {
            let told = told_of(&world.door, &world, operation, &page);
            assert_eq!(told, left, "{operation}");
            let fetched = world.shelf.fetched.load(Ordering::SeqCst);
            assert_eq!(fetched, asked, "{operation}");
        }
    }
}

/// A shelf whose every fetch is told to somebody before.
struct Watched<F>(Arc<Shelf>, F);

impl<F: Fn(&str) + Send + Sync> Texts for Watched<F> {
    fn here(&self, at: At<'_>, content: &str, most: u64) -> Option<Vec<u8>> {
        self.0.here(at, content, most)
    }
    fn fetch(&self, at: At<'_>, content: &str, size: u64, most: u64) -> Option<Vec<u8>> {
        (self.1)(content);
        self.0.fetch(at, content, size, most)
    }
}

/// Texts are asked for in half the time their caller waits, so that an answer comes. The next one goes on
/// with those nobody has asked for yet.
#[test]
fn a_caller_that_waits_less_has_a_shorter_answer_and_the_next_goes_on() {
    let world = World::new();
    let page = many_changed(&world, 12, &[]);
    world.shelf.there.lock().expect("there").clear();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let slow = move |content: &str| {
        seen.lock().expect("asked").push(content.to_owned());
        std::thread::sleep(Duration::from_millis(200));
    };
    let door = Door::new(None, Arc::new(Watched(world.shelf.clone(), slow)));
    let ask = || {
        let until = Instant::now() + Duration::from_secs(3);
        let off = Arc::new(AtomicBool::new(false));
        crate::with_deadline(until, off, || {
            told_of(&door, &world, "files.history", &page)
        });
        std::mem::take(&mut *asked.lock().expect("asked"))
    };
    let first = ask();
    assert!((1..12).contains(&first.len()), "{}", first.len());
    let next = ask();
    assert!(!first.contains(&next[0]), "a text that is gone comes last");
}

/// A server that lets one text wait in vain is not asked for the others, by this answer or the next.
#[test]
fn a_server_that_does_not_answer_is_not_waited_for_text_by_text() {
    let world = World::new();
    let page = many_changed(&world, 3, &[]);
    world.shelf.there.lock().expect("there").clear();
    // What is here is told all the same, but for the text that does not come.
    let mut here = world.shelf.here.lock().expect("here");
    here.insert(content_id(b"New 0\n"), b"New 0\n".to_vec());
    drop(here);
    let stuck = |_: &str| std::thread::sleep(Duration::from_millis(2100));
    let door = Door::new(None, Arc::new(Watched(world.shelf.clone(), stuck)));
    for _ in 0..2 {
        assert_eq!(told_of(&door, &world, "files.history", &page), [2]);
        assert_eq!(world.shelf.fetched.load(Ordering::SeqCst), 1);
    }
    // Nor by what reads the whole drive.
    let left = door.read_all(SERVER, &world.source, Duration::from_secs(1));
    assert_eq!(left.expect("the rows"), 2);
    assert_eq!(world.shelf.fetched.load(Ordering::SeqCst), 1);
}

/// One that says soon that it has a text no longer is there: that it says so often keeps no file out.
#[test]
fn many_texts_that_are_gone_are_not_a_server_that_is_away() {
    let world = World::new();
    let page = many_changed(&world, 21, &[]);
    for n in 0..21 {
        let (old, new) = (format!("Old {n}\n"), format!("New {n}\n"));
        let mut here = world.shelf.here.lock().expect("here");
        here.insert(content_id(new.as_bytes()), new.into_bytes());
        drop(here);
        if n < 20 {
            let mut there = world.shelf.there.lock().expect("there");
            there.remove(&content_id(old.as_bytes()));
        }
    }
    let no = |_: &str| std::thread::sleep(Duration::from_millis(110));
    let door = Door::new(None, Arc::new(Watched(world.shelf.clone(), no)));
    let told = told_of(&door, &world, "files.unreviewed", &page);
    assert!(told.ends_with(&[41, 42]), "{told:?}");
}

/// A file whose rows say another domain's words are in it is not brought here, by none of its texts. What
/// is here of it is read.
#[test]
fn no_text_of_a_labelled_file_is_asked_for() {
    for (here, told, fetched) in [
        (vec![], vec![1, 2, 5, 6], 4),
        (vec!["New 1\n"], vec![1, 2, 4, 5, 6], 4),
        (vec!["New 1\n", "Old 1\n"], vec![1, 2, 3, 4, 5, 6], 4),
    ] {
        let world = World::new();
        let page = many_changed(&world, 3, &[]);
        for text in &here {
            let mut held = world.shelf.here.lock().expect("here");
            held.insert(content_id(text.as_bytes()), text.as_bytes().to_vec());
        }
        world.tables.put(
            "files_entry_sources",
            json!({"id": id("f1"), "domain": DOMAIN, "revision": "1", "sources": "[\"other\"]"}),
        );
        let answer = told_of(&world.door, &world, "files.history", &page);
        assert_eq!(answer, told, "{here:?}");
        assert_eq!(world.shelf.fetched.load(Ordering::SeqCst), fetched);
    }
}

/// While one text is waited for, a round may bring the mark of another file: that one is told no more,
/// although nothing was read that says so, and the text did not come. So it is whether the page waits for
/// the text a file has or for one it had.
#[test]
fn a_mark_that_comes_while_a_text_is_waited_for_counts() {
    for operation in ["files.history", "files.unreviewed"] {
        for is_older in [false, true] {
            let world = World::new();
            let page = many_changed(&world, 2, &[]);
            world.shelf.there.lock().expect("there").clear();
            let mut held = vec!["Old 0\n", "New 0\n"];
            held.extend(is_older.then_some("New 1\n"));
            for text in held {
                let mut here = world.shelf.here.lock().expect("here");
                here.insert(content_id(text.as_bytes()), text.as_bytes().to_vec());
            }
            let is_armed = Arc::new(AtomicBool::new(false));
            let (tables, armed) = (world.tables.clone(), is_armed.clone());
            let mark = move |_: &str| {
                if armed.swap(false, Ordering::SeqCst) {
                    for (table, row) in shut("f0") {
                        tables.put(&table, row);
                    }
                }
            };
            let door = Door::new(None, Arc::new(Watched(world.shelf.clone(), mark)));
            // Both texts of the first file are judged here, so that nothing is after this.
            let told = told_of(&door, &world, operation, &page);
            assert!(told.starts_with(&[1, 2]), "{operation}: {told:?}");
            is_armed.store(true, Ordering::SeqCst);
            let told = told_of(&door, &world, operation, &page);
            assert!(!is_armed.load(Ordering::SeqCst), "nothing was waited for");
            assert!(told.iter().all(|seq| *seq > 2), "{operation}: {told:?}");
        }
    }
}

/// A file that is left out when the page is looked at stays out of this answer, although its mark goes away
/// while a text is waited for: what it was called before was not looked at, and its text not read.
#[test]
fn a_mark_that_goes_while_a_text_is_waited_for_opens_no_earlier_name() {
    for operation in ["files.history", "files.unreviewed"] {
        let world = World::new();
        let mut page = many_changed(&world, 1, &[]);
        world.named("d", "d.bin", "docs", "Dear diary #private\n", false);
        world.shelf.there.lock().expect("there").clear();
        let mut here = world.shelf.here.lock().expect("here");
        here.insert(content_id(b"New 0\n"), b"New 0\n".to_vec());
        drop(here);
        for (table, row) in shut("d") {
            world.tables.put(&table, row);
        }
        let (eid, docs) = (id("d"), id("docs"));
        let text = b"Dear diary #private\n";
        let cid = content_id(text);
        let made = op_create_file(&eid, &docs, "diary.md", &cid, text.len());
        let moved = op_move_file(&eid, &docs, 1, 2, "diary.md", "d.bin", &cid);
        let events = page["events"].as_array_mut().expect("events");
        events.push(history_ev(3, &id("ev3"), json!([made])));
        events.push(history_ev(4, &id("ev4"), json!([moved])));
        page["scanned_through"] = json!("4");
        let tables = world.tables.clone();
        let unmark = move |_: &str| tables.run("DELETE FROM kg_node_tags");
        let door = Door::new(None, Arc::new(Watched(world.shelf.clone(), unmark)));
        for asked in ["while its mark goes", "and after"] {
            *world.tables.remote.lock().expect("remote") = vec![page.clone()];
            let params = json!({"version": 1, "after": "0", "limit": 100, "filter": {}});
            let lesser = door.source(SERVER, &world.source);
            let rows = lesser.replica.remote_query(operation, params);
            let told = json!(rows.expect("an answer")).to_string();
            assert!(world.shelf.fetched.load(Ordering::SeqCst) > 0);
            assert!(!told.contains("diary"), "{operation}, {asked}: {told}");
        }
    }
}

/// Files whose texts are gone are asked about first and again at every call. They leave time for the older
/// text of an open file on the same page, also where its caller does not wait long.
#[test]
fn files_nobody_can_read_leave_time_for_the_older_text_of_an_open_one() {
    let world = World::new();
    let mut page = many_changed(&world, 6, &[]);
    world.named("h", "h.md", "docs", "H new\n", true);
    let (old, new) = (content_id(b"H old\n"), content_id(b"H new\n"));
    let mut there = world.shelf.there.lock().expect("there");
    there.clear();
    there.insert(old.clone(), b"H old\n".to_vec());
    drop(there);
    let made = op_create_file(&id("h"), &id("docs"), "h.md", &old, 6);
    let changed = op_replace_file(&id("h"), 1, 2, &old, 6, &new, 6);
    let events = page["events"].as_array_mut().expect("events");
    events.push(history_ev(13, &id("ev13"), json!([made])));
    events.push(history_ev(14, &id("ev14"), json!([changed])));
    page["scanned_through"] = json!("14");
    let slow = |_: &str| std::thread::sleep(Duration::from_millis(400));
    let door = Door::new(None, Arc::new(Watched(world.shelf.clone(), slow)));
    let until = Instant::now() + Duration::from_secs(3);
    let ask = || told_of(&door, &world, "files.history", &page);
    let told = crate::with_deadline(until, Arc::new(AtomicBool::new(false)), ask);
    assert_eq!(told, [13, 14]);
}

/// The page of these changes, each an event of its own.
fn page_of(ops: Vec<Value>) -> Row {
    let numbered = ops.into_iter().zip(1_u128..);
    let events: Vec<Value> = numbered
        .map(|(op, seq)| history_ev(seq, &id(&format!("ev{seq}")), json!([op])))
        .collect();
    let through = events.len().to_string();
    let page = json!({"events": events, "scanned_through": through});
    page.as_object().cloned().expect("page")
}

/// A private file's row may go while a text is waited for. Then nothing here says any more that it is
/// private, and the answer that was begun with it leaves it out all the same.
#[test]
fn a_private_file_whose_row_goes_meanwhile_stays_out() {
    for operation in ["files.history", "files.unreviewed"] {
        let world = World::new();
        let mut page = many_changed(&world, 1, &[]);
        world.shelf.there.lock().expect("there").clear();
        world.named("s", "papers.pdf", "docs", "%PDF", false);
        for (table, row) in shut("s") {
            world.tables.put(&table, row);
        }
        let made = op_create_file(
            &id("s"),
            &id("docs"),
            "divorce.pdf",
            &content_id(b"%PDF"),
            4,
        );
        let events = page["events"].as_array_mut().expect("events");
        events.push(history_ev(3, &id("ev3"), json!([made])));
        page["scanned_through"] = json!("3");
        let (tables, eid) = (world.tables.clone(), id("s"));
        let go = move |_: &str| {
            tables.run(&format!("DELETE FROM files_entries WHERE id = '{eid}'"));
        };
        let door = Door::new(None, Arc::new(Watched(world.shelf.clone(), go)));
        let told = told_of(&door, &world, operation, &page);
        assert!(world.shelf.fetched.load(Ordering::SeqCst) > 0);
        assert!(!told.contains(&3), "{operation}: {told:?}");
    }
}

/// So it is with a file nobody had read when the answer was begun: no change and no proposal names it, though
/// an earlier text was open. If its text is found to be open as well, nothing here says any more what it is.
#[test]
fn an_unread_file_whose_row_goes_meanwhile_stays_out() {
    let before = "Plans\n";
    let of = |text: &str| content_id(text.as_bytes());
    let texts = ["Dear diary #private\n", "Dear diary\n"];
    let cases = crate::door::NAME_FILES.map(|operation| texts.map(|now| (operation, now)));
    for (operation, now) in cases.into_iter().flatten() {
        let world = World::new();
        world.folder("docs", "root", "Docs");
        world.named("s", "papers.md", "docs", now, false);
        let mut here = world.shelf.here.lock().expect("here");
        here.insert(of(before), before.as_bytes().to_vec());
        drop(here);
        let made = op_create_file(&id("s"), &id("docs"), "divorce.md", &of(before), 6);
        let changed = op_replace_file(&id("s"), 1, 2, &of(before), 6, &of(now), now.len());
        let moved = json!({"op": "move", "id": id("s"), "parent_id": id("docs"),
            "name": "divorce.md", "expected_revision": "2"});
        let page = if operation.starts_with("files.proposal") {
            let page = json!({"proposals": [{"id": id("r"), "proposal_id": id("p"),
                "change": {"operations": [moved]}}], "next": null});
            page.as_object().cloned().expect("page")
        } else {
            page_of(vec![made, changed])
        };
        let (tables, eid) = (world.tables.clone(), id("s"));
        let go = move |_: &str| {
            tables.run(&format!("DELETE FROM files_entries WHERE id = '{eid}'"));
        };
        let door = Door::new(None, Arc::new(Watched(world.shelf.clone(), go)));
        *world.tables.remote.lock().expect("remote") = vec![page];
        let asked = json!({"version": 1, "after": "0", "limit": 100, "filter": {}});
        let lesser = door.source(SERVER, &world.source);
        let rows = lesser.replica.remote_query(operation, asked);
        let told = json!(rows.expect("an answer")).to_string();
        assert_eq!(world.shelf.fetched.load(Ordering::SeqCst), 1, "{operation}");
        let is_told = told.contains("divorce") || told.contains(&id("s"));
        assert!(!is_told, "{operation}: {told}");
    }
}

/// A change of a file is told only where its text is open by every name it is known by: today's, and those
/// the change says. One whose row has not come here is not told by what the change calls it.
#[test]
fn a_change_is_judged_by_todays_name_and_by_its_own() {
    let old = "Dear diary #private\n";
    let (cid, docs) = (content_id(old.as_bytes()), id("docs"));
    let made = |name: &str| op_create_file(&id("d"), &docs, name, &cid, old.len());
    let told = |world: &World, ops| told_of(&world.door, world, "files.unreviewed", &page_of(ops));
    for is_there in [false, true] {
        let world = World::new();
        world.folder("docs", "root", "Docs");
        world.named("d", "d.md", "docs", "Now open\n", true);
        if is_there {
            let mut there = world.shelf.there.lock().expect("there");
            there.insert(cid.clone(), old.as_bytes().to_vec());
        }
        assert!(told(&world, vec![made("affair")]).is_empty(), "{is_there}");
    }
    let world = World::new();
    let moved = op_move_file(&id("d"), &docs, 1, 2, "divorce.pdf", "papers.pdf", &cid);
    assert!(told(&world, vec![made("divorce.pdf"), moved]).is_empty());
}

/// What is open is told: a recording and its new name, a note's new name also where that holds no tag, a
/// folder's, and a change of a private text into an open one, without the text it had.
#[test]
fn what_is_open_is_told_with_its_names() {
    for operation in ["files.history", "files.unreviewed"] {
        let world = World::new();
        world.folder("docs", "root", "Docs");
        world.named("m", "mic.wav", "docs", "RIFF", false);
        world.named("y", "plan.yaml", "docs", "a: 1\n", false);
        world.named("r", "r.md", "docs", "After\n", true);
        let before = "Before #private\n";
        let mut here = world.shelf.here.lock().expect("here");
        here.insert(content_id(before.as_bytes()), before.as_bytes().to_vec());
        drop(here);
        let of = |text: &str| content_id(text.as_bytes());
        let (wav, plan, docs) = (of("RIFF"), of("a: 1\n"), id("docs"));
        let mut folder = op_move_file(&docs, &id("root"), 1, 2, "Old docs", "Docs", "x");
        folder["before_content_id"] = Value::Null;
        folder["after_content_id"] = Value::Null;
        let page = page_of(vec![
            op_create_file(&id("m"), &docs, "take.wav", &wav, 4),
            op_move_file(&id("m"), &docs, 1, 2, "take.wav", "mic.wav", &wav),
            op_move_file(&id("y"), &docs, 1, 2, "plan.txt", "plan.yaml", &plan),
            op_create_file(&id("r"), &docs, "r.md", &of(before), before.len()),
            op_replace_file(&id("r"), 1, 2, &of(before), before.len(), &of("After\n"), 6),
            folder,
        ]);
        let mut open = vec![1, 2, 3, 5, 6];
        if operation == "files.history" {
            // How these two began is on no page here, so nobody can say what they were called.
            open.retain(|seq| ![3, 6].contains(seq));
        }
        let told = told_of(&world.door, &world, operation, &page);
        assert_eq!(told, open, "{operation}");
    }
}

/// Two files with one text: that the server does not lend it for the first says nothing of the second.
#[test]
fn a_text_is_asked_for_by_each_file_that_has_it() {
    struct ByEntry(Arc<Shelf>, String);
    impl Texts for ByEntry {
        fn here(&self, _: At<'_>, _: &str, _: u64) -> Option<Vec<u8>> {
            None
        }
        fn fetch(&self, at: At<'_>, content: &str, size: u64, most: u64) -> Option<Vec<u8>> {
            (at.entry != self.1).then(|| self.0.fetch(at, content, size, most))?
        }
    }
    for operation in ["files.history", "files.unreviewed"] {
        let world = World::new();
        world.folder("docs", "root", "Docs");
        let made = ["a", "b"].map(|name| {
            world.named(name, &format!("{name}.md"), "docs", "Same\n", false);
            let cid = content_id(b"Same\n");
            op_create_file(&id(name), &id("docs"), &format!("{name}.md"), &cid, 5)
        });
        let door = Door::new(None, Arc::new(ByEntry(world.shelf.clone(), id("a"))));
        let told = told_of(&door, &world, operation, &page_of(made.to_vec()));
        assert_eq!(told, [1, 2], "{operation}");
    }
}

/// The texts a page does not name itself are read in what is left of the half as well: the answer comes
/// before its caller has gone.
#[test]
fn a_short_wait_is_enough_for_older_texts_that_are_not_on_the_page() {
    let world = World::new();
    world.folder("docs", "root", "Docs");
    let text = |n: usize| format!("Version {n}\n");
    let of = |n: usize| content_id(text(n).as_bytes());
    world.named("h", "h.md", "docs", &text(13), true);
    let made = op_create_file(&id("h"), &id("docs"), "h.md", &of(1), text(1).len());
    let mut ops = vec![made];
    for n in 1..13 {
        let mut there = world.shelf.there.lock().expect("there");
        there.insert(of(n), text(n).into_bytes());
        let (rev, sizes) = (n as u128, [text(n).len(), text(n + 1).len()]);
        let to = of(n + 1);
        ops.push(op_replace_file(
            &id("h"),
            rev,
            rev + 1,
            &of(n),
            sizes[0],
            &to,
            sizes[1],
        ));
    }
    for n in 0..6 {
        let (name, now) = (format!("w{n}"), format!("Unread {n}\n"));
        world.named(&name, &format!("{name}.md"), "docs", &now, false);
        let cid = content_id(now.as_bytes());
        ops.push(op_create_file(
            &id(&name),
            &id("docs"),
            &format!("{name}.md"),
            &cid,
            now.len(),
        ));
    }
    let replica = Arc::new(ScriptedHistoryReplica {
        tables: world.tables.clone(),
        events: Mutex::new(page_of(ops)["events"].as_array().cloned().expect("events")),
        head_seq: Mutex::new(19),
        empty_refresh: Mutex::new(false),
        trace: Mutex::new(Vec::new()),
        restore_on_second_page: Mutex::new(None),
        malformed_limit_49: Mutex::new(false),
    });
    let slow = |_: &str| std::thread::sleep(Duration::from_millis(600));
    let door = Door::new(None, Arc::new(Watched(world.shelf.clone(), slow)));
    let source = Source {
        replica,
        ..world.source.clone()
    };
    let ends = Instant::now() + Duration::from_secs(4);
    door.ends_at(ends);
    let asked = json!({"version": 1, "after": "12", "limit": 50, "filter": {}});
    let lesser = door.source(SERVER, &source);
    let rows = lesser.replica.remote_query("files.history", asked);
    let rows = rows.expect("an answer");
    assert!(Instant::now() < ends, "nobody waits for it any more");
    assert!(!rows[0]["events"].as_array().expect("events").is_empty());
}

/// What waits to be decided names files as the history does. A text it would write is judged by nobody, as
/// it cannot be had here, so such a proposal is left out.
#[test]
fn a_proposal_is_told_with_the_file_nobody_has_read_yet() {
    let world = World::new();
    many_changed(&world, 3, &[1]);
    let proposal = |n: usize, change: Value| {
        json!({"id": id(&format!("r{n}")), "proposal_id": id(&format!("p{n}")), "domain": DOMAIN,
            "revision": "1", "status": "open", "digest": "d", "change": {"operations": [change]},
            "reviewers": ["person:ana"], "proposer_actor": "agent:a", "source_labels": [],
            "created_at_ms": 1})
    };
    let moved = |n: usize| {
        proposal(
            n,
            json!({"op": "move", "id": id(&format!("f{n}")), "parent_id": id("docs"),
                "name": "Else.md", "expected_revision": "2"}),
        )
    };
    let written = proposal(
        2,
        json!({"op": "replace", "id": id("f2"), "content_id": content_id(b"Next\n"), "size": 5,
            "expected_revision": "2"}),
    );
    let page = json!({"proposals": [moved(0), moved(1), written], "next": null});
    *world.tables.remote.lock().expect("remote") = vec![page.as_object().cloned().expect("a page")];
    let lesser = world.lesser();
    let told = lesser.replica.remote_query("files.proposals", json!({}));
    let told = told.expect("the proposals");
    assert_eq!(told[0]["proposals"], json!([moved(0)]));
}

#[test]
fn history_filtering_withholds_stale_response_on_restore_and_rejects_empty_ops() {
    let tables = held();
    let shelf = Arc::new(Shelf::default());
    let door = Door::new(None, shelf.clone());

    let root = id("root");
    let eid = id("staleev");
    let priv_bytes = b"Secret on pre-restore branch #private\n";
    let open_bin = b"\x89PNG\r\n\x1a\nopen-stale";
    let priv_cid = content_id(priv_bytes);
    let open_cid = content_id(open_bin);
    shelf
        .here
        .lock()
        .expect("here")
        .insert(priv_cid.clone(), priv_bytes.to_vec());
    shelf
        .here
        .lock()
        .expect("here")
        .insert(open_cid.clone(), open_bin.to_vec());

    tables.put(
        "files_entries",
        json!({"id": root, "parent_id": root, "name": "notes", "kind": "dir",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live"}),
    );
    // Replica lags behind with a binary name, while pre-restore response held a Markdown creation/rename.
    tables.put(
        "files_entries",
        json!({"id": eid, "parent_id": root, "name": "a.bin", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": open_cid, "size": open_bin.len()}),
    );

    let ev = history_ev;

    /// Replica wrapper returning a scripted sequence of `files.history` pages in call order.
    struct QueueReplica {
        tables: Arc<Tables>,
        pages: Mutex<std::collections::VecDeque<Vec<Map<String, Value>>>>,
    }
    impl keeper_ports::Replica for QueueReplica {
        fn caught_up(&self, _: &dyn Fn() -> bool) -> Result<bool, keeper_ports::ReplicaError> {
            Ok(true)
        }
        fn mutate(
            &self,
            ops: Vec<keeper_ports::RowOp>,
        ) -> Result<String, keeper_ports::ReplicaError> {
            self.tables.mutate(ops)
        }
        fn query(
            &self,
            sql: &str,
            params: &[Value],
        ) -> Result<Vec<Map<String, Value>>, keeper_ports::ReplicaError> {
            self.tables.query(sql, params)
        }
        fn query_covered(
            &self,
            sql: &str,
            params: &[Value],
            base: &keeper_ports::WindowBase,
            units: &[String],
        ) -> Result<keeper_ports::Covered, keeper_ports::ReplicaError> {
            self.tables.query_covered(sql, params, base, units)
        }
        fn subscribe(&self, unit: keeper_ports::Unit) -> Result<(), keeper_ports::ReplicaError> {
            self.tables.subscribe(unit)
        }
        fn set_window(
            &self,
            base: &keeper_ports::WindowBase,
            units: &[String],
        ) -> Result<(), keeper_ports::ReplicaError> {
            self.tables.set_window(base, units)
        }
        fn window_state(
            &self,
            base: &keeper_ports::WindowBase,
        ) -> Result<keeper_ports::WindowState, keeper_ports::ReplicaError> {
            self.tables.window_state(base)
        }
        fn set_presence(
            &self,
            scope_key: &str,
            doc: Option<Value>,
        ) -> Result<(), keeper_ports::ReplicaError> {
            self.tables.set_presence(scope_key, doc)
        }
        fn presence(
            &self,
            scope_key: &str,
        ) -> Result<Vec<keeper_ports::Peer>, keeper_ports::ReplicaError> {
            self.tables.presence(scope_key)
        }
        fn commit_with_blobs(
            &self,
            blobs: Vec<keeper_ports::BlobBody>,
            ops: Vec<keeper_ports::RowOp>,
        ) -> Result<String, keeper_ports::ReplicaError> {
            self.tables.commit_with_blobs(blobs, ops)
        }
        fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
            self.tables.fetch_blob(blob)
        }
        fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
            self.tables.cached_blob(blob)
        }
        fn delivery(
            &self,
            commit_id: &str,
        ) -> Result<keeper_ports::Delivery, keeper_ports::ReplicaError> {
            self.tables.delivery(commit_id)
        }
        fn row_writes(
            &self,
            table: &str,
            row_id: &str,
            field: Option<&str>,
        ) -> Result<keeper_ports::RowWrites, keeper_ports::ReplicaError> {
            self.tables.row_writes(table, row_id, field)
        }
        fn refused_commits(
            &self,
            table: &str,
        ) -> Result<Vec<keeper_ports::RefusedCommit>, keeper_ports::ReplicaError> {
            self.tables.refused_commits(table)
        }
        fn granted(
            &self,
            table: &str,
            variable: &str,
        ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
            self.tables.granted(table, variable)
        }
        fn revoked_units(
            &self,
            base: &keeper_ports::WindowBase,
        ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
            self.tables.revoked_units(base)
        }
        fn upload_refusals(&self) -> Vec<keeper_ports::UploadRefusal> {
            self.tables.upload_refusals()
        }
        fn blob_cache_bytes(&self) -> Result<u64, keeper_ports::ReplicaError> {
            self.tables.blob_cache_bytes()
        }
        fn mutate_superseding(
            &self,
            ops: Vec<keeper_ports::RowOp>,
            earlier: Vec<String>,
        ) -> Result<String, keeper_ports::ReplicaError> {
            self.tables.mutate_superseding(ops, earlier)
        }
        fn remote_query(
            &self,
            name: &str,
            params: Value,
        ) -> Result<Vec<Map<String, Value>>, keeper_ports::ReplicaError> {
            if name != "files.history" {
                return self.tables.remote_query(name, params);
            }
            Ok(self
                .pages
                .lock()
                .expect("pages")
                .pop_front()
                .unwrap_or_default())
        }
        fn remote_command(
            &self,
            operation_id: &str,
            request_id: &str,
            params: Value,
        ) -> Result<keeper_ports::CommandResult, keeper_ports::ReplicaError> {
            self.tables.remote_command(operation_id, request_id, params)
        }
        fn sync_now(&self) {
            self.tables.sync_now();
        }
        fn state(&self) -> keeper_ports::ReplicaState {
            self.tables.state()
        }
        fn watch(&self) -> tokio::sync::watch::Receiver<keeper_ports::ReplicaState> {
            self.tables.watch()
        }
        fn close(&self) {
            self.tables.close();
        }
        fn join(&self) -> bool {
            self.tables.join()
        }
    }

    let page_of = |events: Vec<Value>, scanned: &str| -> Vec<Map<String, Value>> {
        let mut row = Map::new();
        row.insert("events".to_owned(), Value::Array(events));
        row.insert(
            "scanned_through".to_owned(),
            Value::String(scanned.to_owned()),
        );
        vec![row]
    };

    let create_bin = ev(
        10,
        "01ST0000000000000000000010",
        json!([op_create_file(
            &eid,
            &root,
            "a.bin",
            &priv_cid,
            priv_bytes.len()
        )]),
    );
    let create_md = ev(
        10,
        "01MD0000000000000000000010",
        json!([op_create_file(
            &eid,
            &root,
            "a.md",
            &priv_cid,
            priv_bytes.len()
        )]),
    );
    let move_md = ev(
        11,
        "01ST0000000000000000000011",
        json!([op_move_file(&eid, &root, 1, 2, "a.bin", "a.md", &priv_cid)]),
    );
    let move_bin = ev(
        12,
        "01ST0000000000000000000012",
        json!([op_move_file(&eid, &root, 2, 3, "a.md", "a.bin", &priv_cid)]),
    );
    let replace_open = ev(
        13,
        "01ST0000000000000000000013",
        json!([op_replace_file(
            &eid,
            3,
            4,
            &priv_cid,
            priv_bytes.len(),
            &open_cid,
            open_bin.len(),
        )]),
    );

    let replica = Arc::new(QueueReplica {
        tables: tables.clone(),
        pages: Mutex::new(std::collections::VecDeque::new()),
    });
    let source = Source {
        database: DOMAIN.to_owned(),
        replica: replica.clone(),
        actor: "ana".to_owned(),
        client: "device".to_owned(),
    };
    let lesser = door.source(SERVER, &source);

    // Case 1 (P1): caller received private Markdown creation (limit=1), then server restored
    // to before `eid` existed (replay returns empty events). Must withhold the stale event.
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(vec![create_md.clone()], "10"));
        q.push_back(page_of(vec![], "0"));
    }
    let res1 = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 1, "filter": {"entity_id": eid}}),
        )
        .expect("res1");
    assert!(
        res1[0]["events"].as_array().expect("events").is_empty(),
        "stale pre-restore Markdown creation must be withheld when restored replay lacks it: {res1:?}"
    );

    // Case 2 (P1): caller received [create_bin, move_md] (limit=2), then server restored to
    // earlier nonempty history [create_bin] only. Must withhold because move_md is absent from replay.
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(vec![create_bin.clone(), move_md.clone()], "11"));
        q.push_back(page_of(vec![create_bin.clone()], "10"));
    }
    let res2 = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 2, "filter": {"entity_id": eid}}),
        )
        .expect("res2");
    assert!(
        res2[0]["events"].as_array().expect("events").is_empty(),
        "stale pre-restore rename must be withheld when restored replay lacks it: {res2:?}"
    );

    // Case 3 (P2): short initial page with empty `ops: []` on rename events must NOT populate
    // cache and must fail closed if refresh also has empty ops.
    let empty_ops_11 = ev(11, "01ST0000000000000000000011", json!([]));
    let empty_ops_12 = ev(12, "01ST0000000000000000000012", json!([]));
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(
            vec![
                create_bin.clone(),
                empty_ops_11.clone(),
                empty_ops_12.clone(),
                replace_open.clone(),
            ],
            "13",
        ));
        q.push_back(page_of(
            vec![
                create_bin.clone(),
                empty_ops_11.clone(),
                empty_ops_12.clone(),
                replace_open.clone(),
            ],
            "13",
        ));
    }
    let res3 = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": eid}}),
        )
        .expect("res3");
    assert!(
        res3[0]["events"].as_array().expect("events").is_empty(),
        "events with empty ops must fail closed and withhold rev 1: {res3:?}"
    );

    // Case 4 (P2): subsequent valid query must NOT reuse any poisoned cache from Case 3;
    // it replays cleanly from 0, sees move_md, and hides rev 1.
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(vec![create_bin.clone()], "10"));
        q.push_back(page_of(
            vec![
                create_bin.clone(),
                move_md.clone(),
                move_bin.clone(),
                replace_open.clone(),
            ],
            "13",
        ));
    }
    let res4 = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 1, "filter": {"entity_id": eid}}),
        )
        .expect("res4");
    assert!(
        res4[0]["events"].as_array().expect("events").is_empty(),
        "valid follow-up after empty-ops page must replay cleanly and hide rev 1: {res4:?}"
    );

    // Case 5 (P1): move ops stripped of `name` (not a carried cross-drive `drive_key` move)
    // must fail validation on both short initial pages and refreshes and never poison the cache.
    let eid_move = id("stripmov");
    let priv_move_bytes = b"Secret under stripped move #private\n";
    let priv_move_cid = content_id(priv_move_bytes);
    shelf
        .here
        .lock()
        .expect("here")
        .insert(priv_move_cid.clone(), priv_move_bytes.to_vec());
    tables.put(
        "files_entries",
        json!({"id": eid_move, "parent_id": root, "name": "m.bin", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": open_cid, "size": open_bin.len()}),
    );
    let m_create = ev(
        20,
        "01MV0000000000000000000020",
        json!([op_create_file(
            &eid_move,
            &root,
            "m.bin",
            &priv_move_cid,
            priv_move_bytes.len()
        )]),
    );
    let m_stripped_move = ev(
        21,
        "01MV0000000000000000000021",
        json!([{"entity_type": "entry", "entity_id": eid_move, "operation": "move",
            "before_revision": "1", "after_revision": "2",
            "before_content_id": priv_move_cid, "after_content_id": priv_move_cid,
            "before_value": {"parent_id": root}, "after_value": {"parent_id": root}}]),
    );
    let m_real_move_md = ev(
        21,
        "01MV0000000000000000000021",
        json!([op_move_file(
            &eid_move,
            &root,
            1,
            2,
            "m.bin",
            "m.md",
            &priv_move_cid
        )]),
    );
    let m_real_move_bin = ev(
        22,
        "01MV0000000000000000000022",
        json!([op_move_file(
            &eid_move,
            &root,
            2,
            3,
            "m.md",
            "m.bin",
            &priv_move_cid
        )]),
    );
    let m_replace = ev(
        23,
        "01MV0000000000000000000023",
        json!([op_replace_file(
            &eid_move,
            3,
            4,
            &priv_move_cid,
            priv_move_bytes.len(),
            &open_cid,
            open_bin.len(),
        )]),
    );
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(
            vec![m_create.clone(), m_stripped_move.clone(), m_replace.clone()],
            "23",
        ));
        q.push_back(page_of(
            vec![m_create.clone(), m_stripped_move.clone(), m_replace.clone()],
            "23",
        ));
    }
    let res5 = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": eid_move}}),
        )
        .expect("res5");
    assert!(
        res5[0]["events"].as_array().expect("events").is_empty(),
        "stripped move without name must fail closed: {res5:?}"
    );
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(vec![m_create.clone()], "20"));
        q.push_back(page_of(
            vec![
                m_create.clone(),
                m_real_move_md.clone(),
                m_real_move_bin.clone(),
                m_replace.clone(),
            ],
            "23",
        ));
    }
    let res5_next = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 1, "filter": {"entity_id": eid_move}}),
        )
        .expect("res5_next");
    assert!(
        res5_next[0]["events"]
            .as_array()
            .expect("events")
            .is_empty(),
        "valid follow-up after stripped move must replay cleanly and hide rev 1: {res5_next:?}"
    );

    // Case 6 (P1): creation missing `after_content_id` while `after_value.content_id` carries
    // a private Markdown content ID must be rejected and never expose the content ID.
    let eid_nocid = id("nocidmd");
    let priv_nocid_bytes = b"Secret with missing after_content_id #private\n";
    let priv_nocid = content_id(priv_nocid_bytes);
    shelf
        .here
        .lock()
        .expect("here")
        .insert(priv_nocid.clone(), priv_nocid_bytes.to_vec());
    let mut bad_create_op = op_create_file(
        &eid_nocid,
        &root,
        "secret.md",
        &priv_nocid,
        priv_nocid_bytes.len(),
    );
    bad_create_op
        .as_object_mut()
        .expect("obj")
        .remove("after_content_id");
    let bad_create = ev(30, "01NC0000000000000000000030", json!([bad_create_op]));
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(vec![bad_create.clone()], "30"));
        q.push_back(page_of(vec![bad_create.clone()], "30"));
    }
    let res6 = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": eid_nocid}}),
        )
        .expect("res6");
    assert!(
        !Value::Array(res6.into_iter().map(Value::Object).collect())
            .to_string()
            .contains(&priv_nocid),
        "create missing after_content_id must not expose after_value.content_id"
    );

    // Case 7 (P2): event items with missing or null `ops` must be dropped rather than
    // returning malformed headers with `op_count: 1`.
    let missing_ops_ev =
        json!({"event": {"id": "01NO0000000000000000000040", "seq": "40", "op_count": 1}});
    let null_ops_ev = json!({"event": {"id": "01NO0000000000000000000041", "seq": "41", "op_count": 1}, "ops": null});
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(vec![missing_ops_ev, null_ops_ev], "41"));
    }
    let res7 = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": eid}}),
        )
        .expect("res7");
    assert!(
        res7[0]["events"].as_array().expect("events").is_empty(),
        "events with missing or null ops must be dropped: {res7:?}"
    );

    // Case 8 (P1): unexpected `after_value.content_id` on a `move` must be rejected.
    let eid_movecid = id("movecid");
    let priv_mc_bytes = b"Secret move embedded cid #private\n";
    let priv_mc_cid = content_id(priv_mc_bytes);
    shelf
        .here
        .lock()
        .expect("here")
        .insert(priv_mc_cid.clone(), priv_mc_bytes.to_vec());
    tables.put(
        "files_entries",
        json!({"id": eid_movecid, "parent_id": root, "name": "x.bin", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": open_cid, "size": open_bin.len()}),
    );
    let mc_create = ev(
        50,
        "01MC0000000000000000000050",
        json!([op_create_file(
            &eid_movecid,
            &root,
            "x.bin",
            &priv_mc_cid,
            priv_mc_bytes.len()
        )]),
    );
    let mut mc_bad_move_op = op_move_file(&eid_movecid, &root, 1, 2, "x.bin", "x.md", &priv_mc_cid);
    mc_bad_move_op["after_value"]["content_id"] = json!(open_cid);
    let mc_bad_move = ev(51, "01MC0000000000000000000051", json!([mc_bad_move_op]));
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(vec![mc_create.clone(), mc_bad_move.clone()], "51"));
        q.push_back(page_of(vec![mc_create.clone(), mc_bad_move.clone()], "51"));
    }
    let res8 = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": eid_movecid}}),
        )
        .expect("res8");
    assert!(
        res8[0]["events"].as_array().expect("events").is_empty(),
        "move with embedded content_id must be rejected and fail closed: {res8:?}"
    );

    // Case 9 (P1): discontinuous revision chain (rev 1 -> 3..4) AND move whose equal content_ids
    // disagree with active content must both fail closed.
    let eid_gap = id("revgap");
    let priv_gap_bytes = b"Secret across skipped revision #private\n";
    let priv_gap_cid = content_id(priv_gap_bytes);
    shelf
        .here
        .lock()
        .expect("here")
        .insert(priv_gap_cid.clone(), priv_gap_bytes.to_vec());
    tables.put(
        "files_entries",
        json!({"id": eid_gap, "parent_id": root, "name": "g.bin", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": open_cid, "size": open_bin.len()}),
    );
    let gap_create = ev(
        60,
        "01GP0000000000000000000060",
        json!([op_create_file(
            &eid_gap,
            &root,
            "g.bin",
            &priv_gap_cid,
            priv_gap_bytes.len()
        )]),
    );
    let gap_replace = ev(
        63,
        "01GP0000000000000000000063",
        json!([op_replace_file(
            &eid_gap,
            3,
            4,
            &priv_gap_cid,
            priv_gap_bytes.len(),
            &open_cid,
            open_bin.len(),
        )]),
    );
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(vec![gap_create.clone(), gap_replace.clone()], "63"));
    }
    let res9a = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": eid_gap}}),
        )
        .expect("res9a");
    assert!(
        res9a[0]["events"].as_array().expect("events").is_empty(),
        "discontinuous rev 1 -> 3..4 must mark replay incomplete and fail closed: {res9a:?}"
    );
    let bad_cid_move = ev(
        61,
        "01GP0000000000000000000061",
        json!([op_move_file(
            &eid_gap, &root, 1, 2, "g.bin", "g.md", &open_cid
        )]),
    );
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(
            vec![gap_create.clone(), bad_cid_move.clone()],
            "61",
        ));
    }
    let res9b = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": eid_gap}}),
        )
        .expect("res9b");
    assert!(
        res9b[0]["events"].as_array().expect("events").is_empty(),
        "move whose equal content_ids disagree with active content must fail closed: {res9b:?}"
    );

    // Case 10 (P1): `replace` with an unexpected `after_value.name` must be rejected.
    let eid_repname = id("repname");
    let open_md_bytes = b"Open initial note.\n";
    let open_md_cid = content_id(open_md_bytes);
    let priv_rep_bytes = b"Private replacement #private\n";
    let priv_rep_cid = content_id(priv_rep_bytes);
    shelf
        .here
        .lock()
        .expect("here")
        .insert(open_md_cid.clone(), open_md_bytes.to_vec());
    shelf
        .here
        .lock()
        .expect("here")
        .insert(priv_rep_cid.clone(), priv_rep_bytes.to_vec());
    let rn_create = ev(
        70,
        "01RN0000000000000000000070",
        json!([op_create_file(
            &eid_repname,
            &root,
            "note.md",
            &open_md_cid,
            open_md_bytes.len()
        )]),
    );
    let mut rn_bad_replace_op = op_replace_file(
        &eid_repname,
        1,
        2,
        &open_md_cid,
        open_md_bytes.len(),
        &priv_rep_cid,
        priv_rep_bytes.len(),
    );
    rn_bad_replace_op["after_value"]["name"] = json!("note.bin");
    let rn_bad_replace = ev(71, "01RN0000000000000000000071", json!([rn_bad_replace_op]));
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(
            vec![rn_create.clone(), rn_bad_replace.clone()],
            "71",
        ));
        q.push_back(page_of(
            vec![rn_create.clone(), rn_bad_replace.clone()],
            "71",
        ));
    }
    let res10 = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": eid_repname}}),
        )
        .expect("res10");
    assert!(
        !Value::Array(res10.into_iter().map(Value::Object).collect())
            .to_string()
            .contains(&priv_rep_cid),
        "replace carrying unexpected after_value.name must not downgrade role or expose private content"
    );

    // Case 11 (P1): file-shaped creation disguised as review, malformed review digest,
    // object-valued ordinal, AND valid 3-field legacy + 6-field current review ops.
    let fake_review = ev(
        80,
        "01RV0000000000000000000080",
        json!([{"entity_type": "review", "entity_id": id("fakerev"), "operation": "create",
            "after_revision": "1", "after_content_id": priv_rep_cid,
            "after_value": {"kind": "file", "name": "secret.md", "content_id": priv_rep_cid}}]),
    );
    let legacy_ack = ev(
        81,
        "01RV0000000000000000000081",
        json!([{"id": "01RV0000000000000000000081/0", "domain": DOMAIN,
            "event_id": "01RV0000000000000000000081", "ordinal": 0, "page_key": "mine/2025-11",
            "entity_type": "review", "entity_id": "01K0000000000000000000S073",
            "operation": "create", "before_revision": null, "after_revision": "1",
            "before_value": null, "before_content_id": null, "after_content_id": null,
            "after_value": {"target_event_id": "01K0000000000000000000S031",
                "kind": "acknowledgement", "reviewer_actor": "person:reviewer"}}]),
    );
    let full_review = ev(
        82,
        "01RV0000000000000000000082",
        json!([
            {"id": "01RV0000000000000000000082/0", "domain": DOMAIN,
             "event_id": "01RV0000000000000000000082", "ordinal": 0, "page_key": "mine/2025-11",
             "entity_type": "entry", "entity_id": id("revopen"), "operation": "delete",
             "before_revision": "1", "after_revision": "2",
             "before_value": {"lifecycle": "live"}, "after_value": {"lifecycle": "deleted"},
             "before_content_id": open_cid, "after_content_id": open_cid},
            {"id": "01RV0000000000000000000082/1", "domain": DOMAIN,
             "event_id": "01RV0000000000000000000082", "ordinal": 1, "page_key": "mine/2025-11",
             "entity_type": "review", "entity_id": "01K0000000000000000000S074",
             "operation": "create", "before_revision": null, "after_revision": "1",
             "before_value": null, "before_content_id": null, "after_content_id": null,
             "after_value": {"id": "01K0000000000000000000S074",
                 "target_event_id": "01K0000000000000000000S031",
                 "target_delta_digest": "2".repeat(64),
                 "kind": "reversal", "reviewer_actor": "person:reviewer", "revision": "1"}}
        ]),
    );
    let mut bad_digest_review = full_review.clone();
    bad_digest_review["event"]["seq"] = json!("83");
    bad_digest_review["ops"][1]["after_value"]["target_delta_digest"] = json!(priv_rep_cid);
    let mut bad_ordinal_review = full_review.clone();
    bad_ordinal_review["event"]["seq"] = json!("84");
    bad_ordinal_review["ops"][1]["ordinal"] = json!({"content_id": priv_rep_cid});
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(
            vec![
                fake_review,
                legacy_ack,
                full_review,
                bad_digest_review,
                bad_ordinal_review,
            ],
            "84",
        ));
    }
    let res11 = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 50}),
        )
        .expect("res11");
    let rev_seqs: Vec<&str> = res11[0]["events"]
        .as_array()
        .expect("events")
        .iter()
        .filter_map(|e| e["event"]["seq"].as_str())
        .collect();
    assert_eq!(
        rev_seqs,
        vec!["81", "82"],
        "only valid 3-field legacy and 6-field current review ops may survive: {res11:?}"
    );

    // Case 12: malformed directory extra field, null content_ids on file move, missing name_fold,
    // object media_type, restore of live file, and two explicit moves in one event must all fail closed.
    let bad_dir = ev(
        90,
        "01DR0000000000000000000090",
        json!([{"entity_type": "entry", "entity_id": root, "operation": "create",
            "before_revision": null, "after_revision": "1",
            "before_value": null, "before_content_id": null, "after_content_id": null,
            "after_value": {"kind": "dir", "drive_key": "mine/notes", "parent_id": root,
                "name": "notes", "name_fold": "notes", "content_id": null, "size": null,
                "media_type": null, "mtime_ms": null, "mode": "normal", "lifecycle": "live",
                "extra": {"name": "unread.md", "content_id": priv_rep_cid}}}]),
    );
    {
        let mut q = replica.pages.lock().expect("pages");
        q.push_back(page_of(vec![bad_dir], "90"));
    }
    let res_dir = lesser
        .replica
        .remote_query(
            "files.history",
            json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": root}}),
        )
        .expect("res_dir");
    assert!(
        res_dir[0]["events"].as_array().expect("events").is_empty(),
        "directory op with unexpected extra field must be dropped: {res_dir:?}"
    );

    let eid_bad = id("badm10");
    let bad_create_base = ev(
        100,
        "01BM0000000000000000000100",
        json!([op_create_file(
            &eid_bad,
            &root,
            "o.bin",
            &open_cid,
            open_bin.len()
        )]),
    );
    let mut null_cids_op = op_move_file(&eid_bad, &root, 1, 2, "o.bin", "n.bin", &open_cid);
    null_cids_op["before_content_id"] = Value::Null;
    null_cids_op["after_content_id"] = Value::Null;
    let mut no_fold_op = op_move_file(&eid_bad, &root, 1, 2, "o.bin", "n.bin", &open_cid);
    no_fold_op["after_value"]
        .as_object_mut()
        .expect("obj")
        .remove("name_fold");
    let mut obj_media_op = op_move_file(&eid_bad, &root, 1, 2, "o.bin", "n.bin", &open_cid);
    obj_media_op["after_value"]["media_type"] = json!({"content_id": priv_rep_cid});
    let restore_live_op = json!({
        "id": "01BM0000000000000000000101/0", "domain": DOMAIN,
        "event_id": "01BM0000000000000000000101", "ordinal": 0, "page_key": "mine/2025-11",
        "entity_type": "entry", "entity_id": eid_bad, "operation": "restore",
        "before_revision": "1", "after_revision": "2",
        "before_value": {"lifecycle": "deleted"}, "after_value": {"lifecycle": "live"},
        "before_content_id": open_cid, "after_content_id": open_cid,
    });
    let two_moves_ops = json!([
        op_move_file(&eid_bad, &root, 1, 2, "o.bin", "n.bin", &open_cid),
        op_move_file(&eid_bad, &root, 1, 2, "n.bin", "o.bin", &open_cid),
    ]);

    for (label, bad_ops) in [
        ("null cids on file move", json!([null_cids_op])),
        ("missing name_fold", json!([no_fold_op])),
        ("object media_type", json!([obj_media_op])),
        ("restore of live", json!([restore_live_op])),
        ("two explicit moves", two_moves_ops),
    ] {
        let bad_ev = ev(101, "01BM0000000000000000000101", bad_ops);
        let page = page_of(vec![bad_create_base.clone(), bad_ev], "101");
        {
            let mut q = replica.pages.lock().expect("pages");
            q.push_back(page.clone());
            q.push_back(page);
        }
        let res = lesser
            .replica
            .remote_query(
                "files.history",
                json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": eid_bad}}),
            )
            .expect(label);
        assert!(
            res[0]["events"].as_array().expect("events").is_empty(),
            "{label} must fail closed: {res:?}"
        );
    }
}

#[test]
fn warm_here_judges_local_files_in_batches_without_fetching_and_honors_stop() {
    use std::sync::atomic::AtomicBool;

    let home = tempfile::tempdir().expect("home");
    let db = home.path().join("private.db");
    let tables = held();
    let shelf = Arc::new(Shelf::default());
    let door = Door::new(Some(&db), shelf.clone());
    let source = Source {
        database: DOMAIN.to_owned(),
        replica: tables.clone(),
        actor: "ana".to_owned(),
        client: "device".to_owned(),
    };
    tables.put(
        "files_entries",
        json!({"id": id("root"), "parent_id": id("root"), "name": "notes", "kind": "dir",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live"}),
    );

    // Populate >128 local open/private files (spanning >1 batch) plus 2 remote-only files.
    let mut open_ids = Vec::new();
    let mut private_ids = Vec::new();
    for i in 0..140usize {
        let entry_id = format!("01W0000000000000000000{i:04}");
        let is_priv = i % 10 == 0;
        let text = if is_priv {
            format!("note {i} #private\n")
        } else {
            format!("note {i} open\n")
        };
        let cid = content_id(text.as_bytes());
        tables.put(
            "files_entries",
            json!({"id": entry_id, "parent_id": id("root"), "name": format!("n{i}.md"),
                "kind": "file", "domain": DOMAIN, "drive_key": "mine/notes",
                "lifecycle": "live", "content_id": cid, "size": text.len()}),
        );
        shelf
            .here
            .lock()
            .expect("here")
            .insert(cid, text.into_bytes());
        if is_priv {
            private_ids.push(entry_id);
        } else {
            open_ids.push(entry_id);
        }
    }
    for i in 0..2usize {
        let entry_id = format!("01R0000000000000000000{i:04}");
        let text = format!("remote only {i}\n");
        let cid = content_id(text.as_bytes());
        tables.put(
            "files_entries",
            json!({"id": entry_id, "parent_id": id("root"), "name": format!("r{i}.md"),
                "kind": "file", "domain": DOMAIN, "drive_key": "mine/notes",
                "lifecycle": "live", "content_id": cid, "size": text.len()}),
        );
        shelf
            .there
            .lock()
            .expect("there")
            .insert(cid, text.into_bytes());
    }

    // Stop after the first persisted batch via `between_batches`.
    let stop = AtomicBool::new(false);
    let mut batches = 0usize;
    let first = door
        .warm_here(SERVER, &source, &stop, || {
            batches += 1;
            false
        })
        .expect("first warm pass");
    assert!(first.stopped, "between_batches returning false stops early");
    assert_eq!(batches, 1);
    assert_eq!(first.judged, 128, "first batch persisted 128 files");
    assert_eq!(first.remaining, 14, "12 local + 2 remote remain");
    assert_eq!(
        shelf.fetched.load(Ordering::SeqCst),
        0,
        "warm_here never fetches from the server"
    );

    // Second pass finishes the remaining 12 local files and leaves only the 2 remote ones.
    let second = door
        .warm_here(SERVER, &source, &stop, || true)
        .expect("second warm pass");
    assert!(!second.stopped);
    assert_eq!(second.judged, 12);
    assert_eq!(second.remaining, 2);
    assert_eq!(shelf.fetched.load(Ordering::SeqCst), 0);

    // Pre-stopped pass returns immediately without touching the replica.
    stop.store(true, Ordering::SeqCst);
    let aborted = door
        .warm_here(SERVER, &source, &stop, || true)
        .expect("stopped pass");
    assert!(aborted.stopped);
    assert_eq!(aborted.judged, 0);

    // Reopening private.db on a fresh Door with NoTexts still knows every warmed verdict.
    let cold_door = Door::new(Some(&db), Arc::new(Shelf::default()));
    let lesser = cold_door.source(SERVER, &source);
    let shown: Vec<String> = lesser
        .replica
        .query("SELECT id FROM files_entries WHERE kind = 'file'", &[])
        .expect("query")
        .into_iter()
        .filter_map(|row| row["id"].as_str().map(str::to_owned))
        .collect();
    for open_id in &open_ids {
        assert!(
            shown.contains(open_id),
            "warmed open file {open_id} visible"
        );
    }
    for priv_id in &private_ids {
        assert!(
            !shown.contains(priv_id),
            "warmed private file {priv_id} hidden"
        );
    }
    assert!(
        !shown.contains(&"01R00000000000000000000000".to_owned()),
        "uncached remote file stays fail-closed hidden"
    );
}

#[test]
fn foreground_hidden_does_not_double_scan_or_thrash_after_hitting_looks_budget() {
    use std::time::Duration;

    /// `Texts` whose `here()` takes 30ms per call and counts calls, simulating
    /// a slow cold drive that hits `LOOKS` (250ms) during the first query.
    struct SlowShelf {
        files: HashMap<String, Vec<u8>>,
        here_calls: AtomicUsize,
    }
    impl Texts for SlowShelf {
        fn here(&self, _: At<'_>, content: &str, _: u64) -> Option<Vec<u8>> {
            self.here_calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(30));
            self.files.get(content).cloned()
        }
        fn fetch(&self, _: At<'_>, _: &str, _: u64, _: u64) -> Option<Vec<u8>> {
            None
        }
    }

    let tables = held();
    tables.put(
        "files_entries",
        json!({"id": id("root"), "parent_id": id("root"), "name": "notes", "kind": "dir",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live"}),
    );
    let mut files = HashMap::new();
    for i in 0..30usize {
        let text = format!("open note {i}\n");
        let cid = content_id(text.as_bytes());
        tables.put(
            "files_entries",
            json!({"id": format!("01S0000000000000000000{i:04}"), "parent_id": id("root"),
                "name": format!("s{i}.md"), "kind": "file", "domain": DOMAIN,
                "drive_key": "mine/notes", "lifecycle": "live", "content_id": cid,
                "size": text.len()}),
        );
        files.insert(cid, text.into_bytes());
    }
    let shelf = Arc::new(SlowShelf {
        files,
        here_calls: AtomicUsize::new(0),
    });
    let door = Door::new(None, shelf.clone());
    let source = Source {
        database: DOMAIN.to_owned(),
        replica: tables,
        actor: "ana".to_owned(),
        client: "device".to_owned(),
    };
    let lesser = door.source(SERVER, &source);

    // First query hits LOOKS (250ms) once (~9 calls) and caches capped_at.
    let _ = lesser
        .replica
        .query("SELECT id FROM files_entries", &[])
        .expect("q1");
    let after_q1 = shelf.here_calls.load(Ordering::SeqCst);
    assert!(
        after_q1 > 0 && after_q1 < 30,
        "first query should stop at LOOKS once, got {after_q1}"
    );

    // Immediate follow-up queries on the same unchanged revision (as in chunked
    // graph.search) must NOT run additional 250ms read_here scans.
    for _ in 0..5 {
        let _ = lesser
            .replica
            .query("SELECT id FROM files_entries", &[])
            .expect("chunk");
    }
    assert_eq!(
        shelf.here_calls.load(Ordering::SeqCst),
        after_q1,
        "chunked queries on unchanged revision must not thrash read_here during RELOOK"
    );
}

#[test]
fn concurrent_warming_during_foreground_read_here_does_not_leave_open_file_hidden() {
    use std::sync::OnceLock;

    /// Simulates a concurrent background warmer publishing the verdict for the
    /// exact same content while foreground `read_here` is reading it, so
    /// `judge_batch` in `read_here` observes zero fresh insertions.
    struct RacingShelf {
        text: String,
        door: OnceLock<Door>,
    }
    impl Texts for RacingShelf {
        fn here(&self, _: At<'_>, content: &str, _: u64) -> Option<Vec<u8>> {
            if content == content_id(self.text.as_bytes()) {
                if let Some(door) = self.door.get() {
                    assert!(door.open_text(&self.text));
                }
                return Some(self.text.as_bytes().to_vec());
            }
            None
        }
        fn fetch(&self, _: At<'_>, _: &str, _: u64, _: u64) -> Option<Vec<u8>> {
            None
        }
    }

    let text = "Open note published concurrently.\n".to_owned();
    let cid = content_id(text.as_bytes());
    let tables = held();
    tables.put(
        "files_entries",
        json!({"id": id("root"), "parent_id": id("root"), "name": "notes", "kind": "dir",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live"}),
    );
    tables.put(
        "files_entries",
        json!({"id": id("race"), "parent_id": id("root"), "name": "race.md", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": cid, "size": text.len()}),
    );
    let shelf = Arc::new(RacingShelf {
        text,
        door: OnceLock::new(),
    });
    let door = Door::new(None, shelf.clone());
    let _ = shelf.door.set(door.clone());
    let source = Source {
        database: DOMAIN.to_owned(),
        replica: tables,
        actor: "ana".to_owned(),
        client: "device".to_owned(),
    };
    let lesser = door.source(SERVER, &source);

    // Must be visible on the very first query AND on immediate follow-up queries.
    for round in 0..2 {
        let rows = lesser
            .replica
            .query("SELECT id FROM files_entries WHERE kind = 'file'", &[])
            .expect("query");
        assert_eq!(
            rows.len(),
            1,
            "round {round}: concurrently judged open file must not stay hidden"
        );
        assert_eq!(rows[0]["id"], id("race"));
    }
}

#[test]
fn warm_here_yields_cooperatively_over_uncached_files_and_reports_persist_failures() {
    use std::sync::atomic::AtomicBool;

    let home = tempfile::tempdir().expect("home");
    let tables = held();
    tables.put(
        "files_entries",
        json!({"id": id("root"), "parent_id": id("root"), "name": "notes", "kind": "dir",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live"}),
    );
    for i in 0..300usize {
        let text = format!("missing file {i}\n");
        tables.put(
            "files_entries",
            json!({"id": format!("01M0000000000000000000{i:04}"), "parent_id": id("root"),
                "name": format!("m{i}.md"), "kind": "file", "domain": DOMAIN,
                "drive_key": "mine/notes", "lifecycle": "live",
                "content_id": content_id(text.as_bytes()), "size": text.len()}),
        );
    }
    let shelf = Arc::new(Shelf::default());
    let door = Door::new(None, shelf.clone());
    let source = Source {
        database: DOMAIN.to_owned(),
        replica: tables.clone(),
        actor: "ana".to_owned(),
        client: "device".to_owned(),
    };
    let stop = AtomicBool::new(false);
    let mut yields = 0usize;
    let out = door
        .warm_here(SERVER, &source, &stop, || {
            yields += 1;
            true
        })
        .expect("warm uncached");
    assert!(!out.stopped);
    assert_eq!(out.judged, 0);
    assert_eq!(out.persisted, 0);
    assert_eq!(out.remaining, 300);
    assert!(
        yields >= 2,
        "300 uncached probes must yield cooperatively at batch boundaries, got {yields}"
    );

    // Returning false on the first yield stops early.
    let mut stopped_yields = 0usize;
    let early = door
        .warm_here(SERVER, &source, &stop, || {
            stopped_yields += 1;
            false
        })
        .expect("warm stop");
    assert!(early.stopped);
    assert_eq!(stopped_yields, 1);

    // Unwritable backing database path distinguishes in-memory `judged` from `persisted == 0`.
    let blocked_dir = home.path().join("blocked_db_dir");
    std::fs::create_dir(&blocked_dir).expect("dir");
    let local_text = "Readable open note\n";
    let local_cid = content_id(local_text.as_bytes());
    let tables2 = held();
    tables2.put(
        "files_entries",
        json!({"id": id("root"), "parent_id": id("root"), "name": "notes", "kind": "dir",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live"}),
    );
    tables2.put(
        "files_entries",
        json!({"id": id("local1"), "parent_id": id("root"), "name": "local.md", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": local_cid, "size": local_text.len()}),
    );
    let shelf2 = Arc::new(Shelf::default());
    shelf2
        .here
        .lock()
        .expect("here")
        .insert(local_cid, local_text.as_bytes().to_vec());
    let unwritable_door = Door::new(Some(&blocked_dir), shelf2);
    let source2 = Source {
        database: DOMAIN.to_owned(),
        replica: tables2,
        actor: "ana".to_owned(),
        client: "device".to_owned(),
    };
    let unwritable = unwritable_door
        .warm_here(SERVER, &source2, &stop, || true)
        .expect("warm with failed persist");
    assert_eq!(unwritable.judged, 1);
    assert_eq!(unwritable.persisted, 0);
    assert_eq!(unwritable.remaining, 0);
}

#[test]
fn warm_here_skipping_skips_known_absent_and_probes_only_new_entries() {
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct CountingTexts {
        shelf: Arc<Shelf>,
        probes: AtomicUsize,
    }
    impl Texts for CountingTexts {
        fn here(&self, at: At<'_>, content: &str, most: u64) -> Option<Vec<u8>> {
            self.probes.fetch_add(1, Ordering::Relaxed);
            self.shelf.here(at, content, most)
        }
        fn fetch(&self, _: At<'_>, _: &str, _: u64, _: u64) -> Option<Vec<u8>> {
            None
        }
    }

    let tables = held();
    tables.put(
        "files_entries",
        json!({"id": id("root"), "parent_id": id("root"), "name": "notes", "kind": "dir",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live"}),
    );
    for i in 0..200usize {
        let text = format!("remote note {i}\n");
        tables.put(
            "files_entries",
            json!({"id": format!("01A0000000000000000000{i:04}"), "parent_id": id("root"),
                "name": format!("r{i}.md"), "kind": "file", "domain": DOMAIN,
                "drive_key": "mine/notes", "lifecycle": "live",
                "content_id": content_id(text.as_bytes()), "size": text.len()}),
        );
    }
    let shelf = Arc::new(Shelf::default());
    let texts = CountingTexts {
        shelf: Arc::clone(&shelf),
        probes: AtomicUsize::new(0),
    };
    let door = Door::new(None, shelf.clone());
    let source = Source {
        database: DOMAIN.to_owned(),
        replica: tables.clone(),
        actor: "ana".to_owned(),
        client: "device".to_owned(),
    };
    let stop = AtomicBool::new(false);

    // First full pass discovers all 200 remote entries are absent.
    let mut absent_set: HashSet<(String, String)> = HashSet::new();
    let mut newly_absent = Vec::new();
    let first = door
        .warm_here_skipping(
            SERVER,
            &source,
            &texts,
            &absent_set,
            &mut newly_absent,
            &stop,
            || true,
        )
        .expect("first warm");
    assert_eq!(first.judged, 0);
    assert_eq!(first.remaining, 200);
    assert_eq!(texts.probes.load(Ordering::Relaxed), 200);
    assert_eq!(newly_absent.len(), 200);
    absent_set.extend(newly_absent);

    // One new local file arrives while the 200 remote entries stay absent:
    // delta pass must probe only the 1 new file instead of all 201 entries.
    let fresh_text = "fresh local note\n";
    let fresh_cid = content_id(fresh_text.as_bytes());
    shelf
        .here
        .lock()
        .expect("here")
        .insert(fresh_cid.clone(), fresh_text.as_bytes().to_vec());
    tables.put(
        "files_entries",
        json!({"id": id("fresh1"), "parent_id": id("root"), "name": "fresh.md", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": fresh_cid, "size": fresh_text.len()}),
    );
    texts.probes.store(0, Ordering::Relaxed);
    let mut delta_absent = Vec::new();
    let second = door
        .warm_here_skipping(
            SERVER,
            &source,
            &texts,
            &absent_set,
            &mut delta_absent,
            &stop,
            || true,
        )
        .expect("delta warm");
    assert_eq!(second.judged, 1);
    assert_eq!(second.remaining, 200);
    assert_eq!(
        texts.probes.load(Ordering::Relaxed),
        1,
        "delta pass must skip known-absent (entry, content) pairs and probe only newly arrived files"
    );
    assert!(delta_absent.is_empty());

    // An unbound earlier entry sharing a content_id with a locally bound entry
    // must NOT suppress probing the locally present entry (full or delta pass).
    struct EntryScopedTexts {
        present_entry: String,
        bytes: Vec<u8>,
        probes: AtomicUsize,
    }
    impl Texts for EntryScopedTexts {
        fn here(&self, at: At<'_>, _content: &str, _most: u64) -> Option<Vec<u8>> {
            self.probes.fetch_add(1, Ordering::Relaxed);
            (at.entry == self.present_entry).then(|| self.bytes.clone())
        }
        fn fetch(&self, _: At<'_>, _: &str, _: u64, _: u64) -> Option<Vec<u8>> {
            None
        }
    }

    let shared_text = "shared boilerplate note\n";
    let shared_cid = content_id(shared_text.as_bytes());
    let unbound_id = "01000000000000000000000001".to_owned();
    let bound_id = "01ZZZZZZZZZZZZZZZZZZZZZZZ9".to_owned();
    tables.put(
        "files_entries",
        json!({"id": unbound_id, "parent_id": id("root"), "name": "unbound-copy.md",
            "kind": "file", "domain": DOMAIN, "drive_key": "mine/unbound",
            "lifecycle": "live", "content_id": shared_cid, "size": shared_text.len()}),
    );
    tables.put(
        "files_entries",
        json!({"id": bound_id, "parent_id": id("root"), "name": "local-copy.md",
            "kind": "file", "domain": DOMAIN, "drive_key": "mine/notes",
            "lifecycle": "live", "content_id": shared_cid, "size": shared_text.len()}),
    );
    // Simulate `unbound_id` already being marked absent from an earlier pass;
    // `bound_id` must still be probed and judged even though it shares `shared_cid`.
    absent_set.insert((unbound_id, shared_cid));
    let scoped = EntryScopedTexts {
        present_entry: bound_id,
        bytes: shared_text.as_bytes().to_vec(),
        probes: AtomicUsize::new(0),
    };
    let mut third_absent = Vec::new();
    let third = door
        .warm_here_skipping(
            SERVER,
            &source,
            &scoped,
            &absent_set,
            &mut third_absent,
            &stop,
            || true,
        )
        .expect("shared content delta warm");
    assert_eq!(
        third.judged, 1,
        "local entry sharing content_id must be judged"
    );
    assert_eq!(scoped.probes.load(Ordering::Relaxed), 1);
    assert!(third_absent.is_empty());

    // Also verify a single full pass (`warm_here_with`, empty `skip`) probes
    // the second locally bound entry after the first unbound entry misses on
    // the same `content_id`.
    let full_text = "another shared boilerplate\n";
    let full_cid = content_id(full_text.as_bytes());
    let full_unbound = "01000000000000000000000002".to_owned();
    let full_bound = "01ZZZZZZZZZZZZZZZZZZZZZZZ8".to_owned();
    tables.put(
        "files_entries",
        json!({"id": full_unbound, "parent_id": id("root"), "name": "unbound-full.md",
            "kind": "file", "domain": DOMAIN, "drive_key": "mine/unbound",
            "lifecycle": "live", "content_id": full_cid, "size": full_text.len()}),
    );
    tables.put(
        "files_entries",
        json!({"id": full_bound, "parent_id": id("root"), "name": "local-full.md",
            "kind": "file", "domain": DOMAIN, "drive_key": "mine/notes",
            "lifecycle": "live", "content_id": full_cid, "size": full_text.len()}),
    );
    let full_scoped = EntryScopedTexts {
        present_entry: full_bound,
        bytes: full_text.as_bytes().to_vec(),
        probes: AtomicUsize::new(0),
    };
    let fourth = door
        .warm_here_with(SERVER, &source, &full_scoped, &stop, || true)
        .expect("shared content full warm");
    assert_eq!(
        fourth.judged, 1,
        "full pass must still probe locally bound entry after earlier unbound miss on same content_id"
    );
}

#[test]
fn lesser_aborts_cold_snapshot_read_here_and_retry_loop_on_deadline() {
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    use keeper_ports::{
        BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica, ReplicaError,
        ReplicaState, RowOp, RowWrites, RowsAt, Unit, UploadRefusal, WindowBase, WindowState,
    };

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CancelOn {
        Schema,
        Snapshot,
        OuterMovingRevision,
    }

    struct CountingCancelReplica {
        inner: Arc<Tables>,
        off: Arc<AtomicBool>,
        mode: CancelOn,
        cancel_on_trigger: bool,
        matched: Arc<AtomicUsize>,
        schema_queries: Arc<AtomicUsize>,
        after_cancel: Arc<AtomicUsize>,
    }

    impl CountingCancelReplica {
        fn record_and_maybe_cancel(&self, sql: &str, is_query_at: bool) -> bool {
            if self.off.load(Ordering::SeqCst) {
                self.after_cancel.fetch_add(1, Ordering::SeqCst);
            }
            if sql.contains("pragma_table_info") {
                self.schema_queries.fetch_add(1, Ordering::SeqCst);
            }
            let hit = match self.mode {
                CancelOn::Schema => sql.contains("pragma_table_info"),
                CancelOn::Snapshot => is_query_at && sql.contains("AS entries"),
                CancelOn::OuterMovingRevision => {
                    is_query_at
                        && !sql.contains("json_group_array")
                        && sql.contains("files_entries")
                }
            };
            if hit && self.matched.fetch_add(1, Ordering::SeqCst) == 0 {
                if self.cancel_on_trigger {
                    self.off.store(true, Ordering::SeqCst);
                }
                return true;
            }
            false
        }
    }

    impl Replica for CountingCancelReplica {
        fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
            self.inner.mutate(ops)
        }
        fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Row>, ReplicaError> {
            self.record_and_maybe_cancel(sql, false);
            self.inner.query(sql, params)
        }
        fn query_at(&self, sql: &str, params: &[Value]) -> Result<RowsAt, ReplicaError> {
            let triggered = self.record_and_maybe_cancel(sql, true);
            let (rows, rev) = self.inner.query_at(sql, params)?;
            if triggered && self.mode == CancelOn::OuterMovingRevision {
                return Ok((rows, Some("999999".to_owned())));
            }
            Ok((rows, rev))
        }
        fn query_covered(
            &self,
            sql: &str,
            params: &[Value],
            base: &WindowBase,
            units: &[String],
        ) -> Result<Covered, ReplicaError> {
            self.inner.query_covered(sql, params, base, units)
        }
        fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
            self.inner.subscribe(unit)
        }
        fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
            self.inner.set_window(base, units)
        }
        fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
            self.inner.window_state(base)
        }
        fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
            self.inner.set_presence(scope_key, doc)
        }
        fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
            self.inner.presence(scope_key)
        }
        fn commit_with_blobs(
            &self,
            blobs: Vec<BlobBody>,
            ops: Vec<RowOp>,
        ) -> Result<String, ReplicaError> {
            self.inner.commit_with_blobs(blobs, ops)
        }
        fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.fetch_blob(blob)
        }
        fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.cached_blob(blob)
        }
        fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
            self.inner.delivery(commit_id)
        }
        fn row_writes(
            &self,
            table: &str,
            row_id: &str,
            field: Option<&str>,
        ) -> Result<RowWrites, ReplicaError> {
            self.inner.row_writes(table, row_id, field)
        }
        fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
            self.inner.refused_commits(table)
        }
        fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
            self.inner.granted(table, variable)
        }
        fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
            self.inner.revoked_units(base)
        }
        fn upload_refusals(&self) -> Vec<UploadRefusal> {
            self.inner.upload_refusals()
        }
        fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
            self.inner.blob_cache_bytes()
        }
        fn mutate_superseding(
            &self,
            ops: Vec<RowOp>,
            earlier: Vec<String>,
        ) -> Result<String, ReplicaError> {
            self.inner.mutate_superseding(ops, earlier)
        }
        fn remote_query(
            &self,
            operation_id: &str,
            params: Value,
        ) -> Result<Vec<Row>, ReplicaError> {
            self.inner.remote_query(operation_id, params)
        }
        fn remote_command(
            &self,
            operation_id: &str,
            request_id: &str,
            params: Value,
        ) -> Result<CommandResult, ReplicaError> {
            self.inner.remote_command(operation_id, request_id, params)
        }
        fn sync_now(&self) {
            self.inner.sync_now()
        }
        fn state(&self) -> ReplicaState {
            self.inner.state()
        }
        fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
            self.inner.watch()
        }
        fn close(&self) {
            self.inner.close()
        }
        fn join(&self) -> bool {
            self.inner.join()
        }
    }

    // 0. Control: a moving revision on the actual outer query (not the snapshot
    // query) genuinely triggers a retry with a second schema discovery read.
    {
        let w = World::new();
        w.file("open1", "root", OPEN, true);
        let off = Arc::new(AtomicBool::new(false));
        let matched = Arc::new(AtomicUsize::new(0));
        let schema_queries = Arc::new(AtomicUsize::new(0));
        let after_cancel = Arc::new(AtomicUsize::new(0));
        let source = Source {
            database: DOMAIN.to_owned(),
            replica: Arc::new(CountingCancelReplica {
                inner: Arc::clone(&w.tables),
                off: Arc::clone(&off),
                mode: CancelOn::OuterMovingRevision,
                cancel_on_trigger: false,
                matched: Arc::clone(&matched),
                schema_queries: Arc::clone(&schema_queries),
                after_cancel: Arc::clone(&after_cancel),
            }),
            actor: "ana".to_owned(),
            client: "device".to_owned(),
        };
        let lesser = w.door.source(SERVER, &source);
        let rows = lesser
            .replica
            .query("SELECT id FROM files_entries WHERE kind = 'file'", &[])
            .expect("retry control must succeed");
        assert_eq!(rows.len(), 1);
        assert_eq!(matched.load(Ordering::SeqCst), 2, "outer query ran twice");
        assert_eq!(
            schema_queries.load(Ordering::SeqCst),
            2,
            "moving revision must trigger a second schema discovery"
        );
    }

    // 1. Cold schema discovery, cold snapshot query, and retry loop each abort
    // with ZERO extra SQL queries and leave `Door` usable afterwards.
    for (label, mode) in [
        ("schema", CancelOn::Schema),
        ("snapshot", CancelOn::Snapshot),
        ("retry", CancelOn::OuterMovingRevision),
    ] {
        let w = World::new();
        w.file("open1", "root", OPEN, true);
        let off = Arc::new(AtomicBool::new(false));
        let matched = Arc::new(AtomicUsize::new(0));
        let schema_queries = Arc::new(AtomicUsize::new(0));
        let after_cancel = Arc::new(AtomicUsize::new(0));
        let source = Source {
            database: DOMAIN.to_owned(),
            replica: Arc::new(CountingCancelReplica {
                inner: Arc::clone(&w.tables),
                off: Arc::clone(&off),
                mode,
                cancel_on_trigger: true,
                matched: Arc::clone(&matched),
                schema_queries: Arc::clone(&schema_queries),
                after_cancel: Arc::clone(&after_cancel),
            }),
            actor: "ana".to_owned(),
            client: "device".to_owned(),
        };
        let lesser = w.door.source(SERVER, &source);
        let err = crate::with_deadline(
            Instant::now() + Duration::from_secs(60),
            Arc::clone(&off),
            || {
                lesser
                    .replica
                    .query("SELECT id FROM files_entries WHERE kind = 'file'", &[])
            },
        )
        .expect_err("cancelled lesser query must fail");
        assert_eq!(
            err,
            ReplicaError::Client("search_too_long".to_owned()),
            "{label}"
        );
        assert_eq!(matched.load(Ordering::SeqCst), 1, "{label}: trigger ran");
        assert_eq!(
            schema_queries.load(Ordering::SeqCst),
            1,
            "{label}: only initial schema discovery ran"
        );
        assert_eq!(
            after_cancel.load(Ordering::SeqCst),
            0,
            "{label}: zero SQL queries after cancellation"
        );

        // A follow-up non-cancelled query on the same Door::source succeeds.
        let rows = lesser
            .replica
            .query("SELECT id FROM files_entries WHERE kind = 'file'", &[])
            .expect("follow-up query must succeed");
        assert_eq!(rows.len(), 1, "{label}: open row visible after retry");
        assert_eq!(rows[0]["id"], id("open1"), "{label}");
    }

    // 2. Cancelling inside `read_here` stops further local probes immediately
    // and does not poison the RELOOK cooldown for a subsequent uncancelled read.
    struct CancellingShelf {
        files: HashMap<String, Vec<u8>>,
        off: Arc<AtomicBool>,
        probes: Arc<AtomicUsize>,
    }
    impl Texts for CancellingShelf {
        fn here(&self, _: At<'_>, content: &str, _: u64) -> Option<Vec<u8>> {
            let n = self.probes.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                self.off.store(true, Ordering::SeqCst);
            }
            self.files.get(content).cloned()
        }
        fn fetch(&self, _: At<'_>, _: &str, _: u64, _: u64) -> Option<Vec<u8>> {
            None
        }
    }

    let tables = held();
    tables.put(
        "files_entries",
        json!({"id": id("root"), "parent_id": id("root"), "name": "notes", "kind": "dir",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live"}),
    );
    let mut file_map = HashMap::new();
    for i in 0..10usize {
        let body = format!("open note {i}\n");
        let cid = content_id(body.as_bytes());
        file_map.insert(cid.clone(), body.into_bytes());
        tables.put(
            "files_entries",
            json!({"id": format!("01C0000000000000000000{i:04}"), "parent_id": id("root"),
                "name": format!("f{i}.md"), "kind": "file", "domain": DOMAIN,
                "drive_key": "mine/notes", "lifecycle": "live",
                "content_id": cid, "size": 12}),
        );
    }
    let off = Arc::new(AtomicBool::new(false));
    let probes = Arc::new(AtomicUsize::new(0));
    let door = Door::new(
        None,
        Arc::new(CancellingShelf {
            files: file_map,
            off: Arc::clone(&off),
            probes: Arc::clone(&probes),
        }),
    );
    let source = Source {
        database: DOMAIN.to_owned(),
        replica: tables,
        actor: "ana".to_owned(),
        client: "device".to_owned(),
    };
    let lesser = door.source(SERVER, &source);
    let err = crate::with_deadline(
        Instant::now() + Duration::from_secs(60),
        Arc::clone(&off),
        || {
            lesser
                .replica
                .query("SELECT id FROM files_entries WHERE kind = 'file'", &[])
        },
    )
    .expect_err("read_here cancellation must fail");
    assert_eq!(err, ReplicaError::Client("search_too_long".to_owned()));
    assert_eq!(
        probes.load(Ordering::SeqCst),
        1,
        "must stop local probes immediately after cancellation"
    );

    // Next uncancelled query judges all 10 files right away (no RELOOK cooldown).
    let rows = lesser
        .replica
        .query("SELECT id FROM files_entries WHERE kind = 'file'", &[])
        .expect("uncancelled follow-up must succeed");
    assert_eq!(rows.len(), 10);

    // 3. Panicking inside `with_deadline` still unwinds the thread-local guard.
    let expired = Arc::new(AtomicBool::new(true));
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::with_deadline(Instant::now(), expired, || -> () {
            panic!("simulated panic inside deadline scope");
        });
    }));
    assert!(panicked.is_err());
    let rows = lesser
        .replica
        .query("SELECT id FROM files_entries WHERE kind = 'file'", &[])
        .expect("deadline guard must be popped on panic");
    assert_eq!(rows.len(), 10);
}

#[test]
fn lesser_forwards_is_behind_from_inner_replica() {
    use std::sync::atomic::AtomicBool;

    struct BehindReplica {
        inner: Arc<Tables>,
        behind: Arc<AtomicBool>,
    }

    impl keeper_ports::Replica for BehindReplica {
        fn mutate(
            &self,
            ops: Vec<keeper_ports::RowOp>,
        ) -> Result<String, keeper_ports::ReplicaError> {
            self.inner.mutate(ops)
        }
        fn query(
            &self,
            sql: &str,
            params: &[Value],
        ) -> Result<Vec<Row>, keeper_ports::ReplicaError> {
            self.inner.query(sql, params)
        }
        fn query_covered(
            &self,
            sql: &str,
            params: &[Value],
            base: &keeper_ports::WindowBase,
            units: &[String],
        ) -> Result<keeper_ports::Covered, keeper_ports::ReplicaError> {
            self.inner.query_covered(sql, params, base, units)
        }
        fn subscribe(&self, unit: keeper_ports::Unit) -> Result<(), keeper_ports::ReplicaError> {
            self.inner.subscribe(unit)
        }
        fn set_window(
            &self,
            base: &keeper_ports::WindowBase,
            units: &[String],
        ) -> Result<(), keeper_ports::ReplicaError> {
            self.inner.set_window(base, units)
        }
        fn window_state(
            &self,
            base: &keeper_ports::WindowBase,
        ) -> Result<keeper_ports::WindowState, keeper_ports::ReplicaError> {
            self.inner.window_state(base)
        }
        fn set_presence(
            &self,
            scope_key: &str,
            doc: Option<Value>,
        ) -> Result<(), keeper_ports::ReplicaError> {
            self.inner.set_presence(scope_key, doc)
        }
        fn presence(
            &self,
            scope_key: &str,
        ) -> Result<Vec<keeper_ports::Peer>, keeper_ports::ReplicaError> {
            self.inner.presence(scope_key)
        }
        fn commit_with_blobs(
            &self,
            blobs: Vec<keeper_ports::BlobBody>,
            ops: Vec<keeper_ports::RowOp>,
        ) -> Result<String, keeper_ports::ReplicaError> {
            self.inner.commit_with_blobs(blobs, ops)
        }
        fn commit_with_blobs_superseding(
            &self,
            blobs: Vec<keeper_ports::BlobBody>,
            ops: Vec<keeper_ports::RowOp>,
            earlier: Vec<String>,
        ) -> Result<String, keeper_ports::ReplicaError> {
            self.inner
                .commit_with_blobs_superseding(blobs, ops, earlier)
        }
        fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
            self.inner.fetch_blob(blob)
        }
        fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
            self.inner.cached_blob(blob)
        }
        fn delivery(
            &self,
            commit_id: &str,
        ) -> Result<keeper_ports::Delivery, keeper_ports::ReplicaError> {
            self.inner.delivery(commit_id)
        }
        fn row_writes(
            &self,
            table: &str,
            row_id: &str,
            field: Option<&str>,
        ) -> Result<keeper_ports::RowWrites, keeper_ports::ReplicaError> {
            self.inner.row_writes(table, row_id, field)
        }
        fn row_unheard(
            &self,
            table: &str,
            row_id: &str,
        ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
            self.inner.row_unheard(table, row_id)
        }
        fn refused_commits(
            &self,
            table: &str,
        ) -> Result<Vec<keeper_ports::RefusedCommit>, keeper_ports::ReplicaError> {
            self.inner.refused_commits(table)
        }
        fn granted(
            &self,
            table: &str,
            variable: &str,
        ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
            self.inner.granted(table, variable)
        }
        fn awaited(&self, unit: &keeper_ports::Unit) -> Result<bool, keeper_ports::ReplicaError> {
            self.inner.awaited(unit)
        }
        fn revoked_units(
            &self,
            base: &keeper_ports::WindowBase,
        ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
            self.inner.revoked_units(base)
        }
        fn upload_refusals(&self) -> Vec<keeper_ports::UploadRefusal> {
            self.inner.upload_refusals()
        }
        fn is_behind(&self) -> bool {
            self.behind.load(Ordering::SeqCst)
        }
        fn blob_cache_bytes(&self) -> Result<u64, keeper_ports::ReplicaError> {
            self.inner.blob_cache_bytes()
        }
        fn mutate_superseding(
            &self,
            ops: Vec<keeper_ports::RowOp>,
            earlier: Vec<String>,
        ) -> Result<String, keeper_ports::ReplicaError> {
            self.inner.mutate_superseding(ops, earlier)
        }
        fn remote_query(
            &self,
            operation_id: &str,
            params: Value,
        ) -> Result<Vec<Row>, keeper_ports::ReplicaError> {
            self.inner.remote_query(operation_id, params)
        }
        fn remote_command(
            &self,
            operation_id: &str,
            request_id: &str,
            params: Value,
        ) -> Result<keeper_ports::CommandResult, keeper_ports::ReplicaError> {
            self.inner.remote_command(operation_id, request_id, params)
        }
        fn sync_now(&self) {
            self.inner.sync_now();
        }
        fn state(&self) -> keeper_ports::ReplicaState {
            self.inner.state()
        }
        fn watch(&self) -> tokio::sync::watch::Receiver<keeper_ports::ReplicaState> {
            self.inner.watch()
        }
        fn close(&self) {
            self.inner.close();
        }
        fn join(&self) -> bool {
            self.inner.join()
        }
    }

    let tables = Arc::new(Tables::new());
    let behind = Arc::new(AtomicBool::new(true));
    let source = Source {
        database: DOMAIN.to_owned(),
        replica: Arc::new(BehindReplica {
            inner: tables,
            behind: Arc::clone(&behind),
        }),
        actor: "ana".to_owned(),
        client: "device".to_owned(),
    };
    let door = Door::new(None, Arc::new(Shelf::default()));
    let lesser = door.source(SERVER, &source);
    assert!(
        lesser.replica.is_behind(),
        "Lesser must forward is_behind() == true from inner replica"
    );
    behind.store(false, Ordering::SeqCst);
    assert!(
        !lesser.replica.is_behind(),
        "Lesser must forward is_behind() == false from inner replica"
    );
}

#[test]
fn names_a_change_warms_unread_open_files_and_refuses_private_ones() {
    let world = World::new();
    world.folder("folder", "root", "folder");
    world.file("open", "folder", OPEN, false);
    world.node_of("open", "Resource");
    world.file("secret", "folder", "secret #private\n", false);
    world.node_of("secret", "Resource");

    let ev_open = id("evopen");
    let ev_priv = id("evpriv");
    world.tables.put(
        "kg_events",
        json!({"id": ev_open, "graph": DOMAIN, "graph_seq": "1", "op_count": 1}),
    );
    world.tables.put(
        "kg_event_ops",
        json!({"id": format!("{ev_open}/0"), "event_id": ev_open, "ordinal": 0, "graph": DOMAIN,
            "entity_type": "node", "entity_id": id("nopen"), "operation": "create",
            "after_value": json!({"id": id("nopen"), "title": "open"}).to_string()}),
    );
    world.tables.put(
        "kg_events",
        json!({"id": ev_priv, "graph": DOMAIN, "graph_seq": "2", "op_count": 1}),
    );
    world.tables.put(
        "kg_event_ops",
        json!({"id": format!("{ev_priv}/0"), "event_id": ev_priv, "ordinal": 0, "graph": DOMAIN,
            "entity_type": "node", "entity_id": id("nsecret"), "operation": "create",
            "after_value": json!({"id": id("nsecret"), "title": "secret"}).to_string()}),
    );

    assert!(
        !world
            .door
            .names_a_change(SERVER, &world.source, &json!({"event_id": ev_open}))
            .expect("names_a_change open"),
        "unread open file referenced by event must be fetched, judged open, and admitted"
    );
    assert!(
        world
            .door
            .names_a_change(SERVER, &world.source, &json!({"event_id": ev_priv}))
            .expect("names_a_change private"),
        "private file referenced by event must still fail closed"
    );
}

#[test]
fn read_all_skips_labelled_and_oversized_unread_files() {
    let world = World::new();
    world.folder("folder", "root", "folder");
    world.file("labelled", "folder", "labelled open text\n", false);
    world.tables.put(
        "files_entry_sources",
        json!({"id": id("labelled"), "sources": "[\"gmail\"]"}),
    );
    let sizeless_cid = content_id(b"sizeless open text\n");
    world.tables.put(
        "files_entries",
        json!({"id": id("sizeless"), "parent_id": id("folder"), "name": "sizeless.md", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": sizeless_cid, "size": Value::Null}),
    );
    let big_cid = content_id(b"oversized-placeholder");
    world.tables.put(
        "files_entries",
        json!({"id": id("big"), "parent_id": id("folder"), "name": "big.md", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": big_cid, "size": (crate::judged::MOST + 1)}),
    );
    world.file("small", "folder", OPEN, false);

    let left = world
        .door
        .read_all(SERVER, &world.source, std::time::Duration::from_secs(2))
        .expect("read_all");
    assert_eq!(left, 2, "labelled and sizeless stay unread");
    assert!(world.sees("small"), "small open file behind them is judged");
    assert!(!world.sees("labelled"), "labelled file is never fetched");
    assert!(!world.sees("sizeless"), "sizeless file stays hidden");
    assert!(!world.sees("big"), "oversized file stays hidden");
    assert_eq!(
        world.shelf.fetched.load(Ordering::SeqCst),
        1,
        "only the small eligible file was fetched"
    );
}

#[test]
fn names_a_change_refuses_mixed_open_and_private_events() {
    let world = World::five();
    let ev_mixed = id("evmixed");
    world.tables.put(
        "kg_events",
        json!({"id": ev_mixed, "graph": DOMAIN, "graph_seq": "10", "op_count": 2}),
    );
    world.tables.put(
        "kg_event_ops",
        json!({"id": format!("{ev_mixed}/0"), "event_id": ev_mixed, "ordinal": 0, "graph": DOMAIN,
            "entity_type": "node", "entity_id": id("nopen"), "operation": "create",
            "after_value": json!({"id": id("nopen"), "title": "open"}).to_string()}),
    );
    world.tables.put(
        "kg_event_ops",
        json!({"id": format!("{ev_mixed}/1"), "event_id": ev_mixed, "ordinal": 1, "graph": DOMAIN,
            "entity_type": "node", "entity_id": id("nprops"), "operation": "create",
            "after_value": json!({"id": id("nprops"), "title": "props"}).to_string()}),
    );
    assert!(
        world
            .door
            .names_a_change(SERVER, &world.source, &json!({"event_id": ev_mixed}))
            .expect("names_a_change mixed"),
        "mixed event touching both an open and a private node must be refused"
    );
}

#[test]
fn read_all_fails_closed_on_double_encoded_sources_and_dedupes_shared_content() {
    let world = World::new();
    world.folder("folder", "root", "folder");
    world.file("double", "folder", "double encoded text\n", false);
    world.tables.put(
        "files_entry_sources",
        json!({"id": id("double"), "sources": "\"[]\""}),
    );
    world.file("dup1", "folder", OPEN, false);
    world.file("dup2", "folder", OPEN, false);

    let left = world
        .door
        .read_all(SERVER, &world.source, std::time::Duration::from_secs(2))
        .expect("read_all");
    assert_eq!(left, 1, "double-encoded sources entry stays unread");
    assert!(world.sees("dup1") && world.sees("dup2"));
    assert!(!world.sees("double"));
    assert_eq!(
        world.shelf.fetched.load(Ordering::SeqCst),
        1,
        "shared content_id is fetched at most once in a batch"
    );
}

#[test]
fn preview_reversal_remote_query_rejects_private_instead_of_empty() {
    let world = World::five();
    let assert_private = |op: &str, params: Value, rows: Vec<serde_json::Map<String, Value>>| {
        *world.tables.remote.lock().expect("remote") = rows;
        let err = world
            .lesser()
            .replica
            .remote_query(op, params)
            .expect_err("private or malformed preview_reversal must reject");
        assert!(
            matches!(
                err,
                keeper_ports::ReplicaError::Rejected { ref code, .. } if code == crate::CODE
            ),
            "{op}: expected private rejection, got {err:?}"
        );
    };

    // Purely private graph.preview_reversal
    let graph_priv = json!({
        "target_event_id": id("evpriv"),
        "outcome": "ready",
        "reason": null,
        "detail": null,
        "expected": [],
        "plan": {
            "target_event_id": id("evpriv"),
            "target_delta_digest": "d",
            "target_graph_seq": "1",
            "retained": [],
            "ops": [{"entity_type": "node", "entity_id": id("nprops"), "operation": "delete"}]
        }
    })
    .as_object()
    .expect("preview")
    .clone();
    assert_private("graph.preview_reversal", json!({}), vec![graph_priv]);

    // Mixed (open + private) graph.preview_reversal with real wire `Expected` (`id`)
    let graph_mixed = json!({
        "target_event_id": id("evmix"),
        "outcome": "ready",
        "reason": null,
        "detail": null,
        "expected": [
            {"entity_type": "node", "id": id("nopen"), "revision": "1", "lifecycle_revision": "1"},
            {"entity_type": "node", "id": id("nprops"), "revision": "1", "lifecycle_revision": "1"}
        ],
        "plan": {
            "target_event_id": id("evmix"),
            "target_delta_digest": "d",
            "target_graph_seq": "2",
            "retained": [],
            "ops": [
                {"entity_type": "node", "entity_id": id("nopen"), "operation": "delete"},
                {"entity_type": "node", "entity_id": id("nprops"), "operation": "delete"}
            ]
        }
    })
    .as_object()
    .expect("mixed")
    .clone();
    assert_private("graph.preview_reversal", json!({}), vec![graph_mixed]);

    // Unheard node ULIDs via wire `id` in `expected`, `detail.entity` (file_ref conflict), and `$ref`
    let graph_unheard_expected = json!({
        "target_event_id": id("evunh1"),
        "outcome": "ready",
        "reason": null,
        "detail": null,
        "expected": [
            {"entity_type": "node", "id": id("nheard"), "revision": "1", "lifecycle_revision": "1"}
        ],
        "plan": {
            "target_event_id": id("evunh1"),
            "target_delta_digest": "d",
            "target_graph_seq": "2",
            "retained": [],
            "ops": [{"entity_type": "node", "entity_id": id("nopen"), "operation": "update"}]
        }
    })
    .as_object()
    .expect("unheard expected")
    .clone();
    assert_private(
        "graph.preview_reversal",
        json!({}),
        vec![graph_unheard_expected],
    );

    let graph_unheard_conflict_entity = json!({
        "target_event_id": id("evunh2"),
        "outcome": "conflict",
        "reason": null,
        "detail": {
            "entity": {"entity_type": "node", "id": id("nheard")},
            "precondition": "file_ref",
            "current_revision": "1"
        },
        "expected": [],
        "plan": {
            "target_event_id": id("evunh2"),
            "target_delta_digest": "d",
            "target_graph_seq": "2",
            "retained": [],
            "ops": [{"entity_type": "node", "entity_id": id("nopen"), "operation": "update"}]
        }
    })
    .as_object()
    .expect("unheard conflict")
    .clone();
    assert_private(
        "graph.preview_reversal",
        json!({}),
        vec![graph_unheard_conflict_entity],
    );

    let graph_unheard_ref = json!({
        "target_event_id": id("evunh3"),
        "outcome": "ready",
        "reason": null,
        "detail": null,
        "expected": [],
        "plan": {
            "target_event_id": id("evunh3"),
            "target_delta_digest": "d",
            "target_graph_seq": "2",
            "retained": [],
            "ops": [{
                "entity_type": "node",
                "entity_id": id("nopen"),
                "operation": "update",
                "before_value": {
                    "properties": {
                        "ref": {"$ref": {"entity_type": "node", "id": id("nheard")}}
                    }
                }
            }]
        }
    })
    .as_object()
    .expect("unheard ref")
    .clone();
    assert_private("graph.preview_reversal", json!({}), vec![graph_unheard_ref]);

    // Malformed missing/null/non-array `plan` / `plan.ops` fail closed on both previews
    for bad_graph in [
        json!({"target_event_id": id("evbad1"), "outcome": "ready", "expected": []}),
        json!({"target_event_id": id("evbad2"), "outcome": "ready", "expected": [], "plan": null}),
        json!({"target_event_id": id("evbad3"), "outcome": "ready", "expected": [], "plan": {"ops": "bad"}}),
    ] {
        assert_private(
            "graph.preview_reversal",
            json!({}),
            vec![bad_graph.as_object().expect("obj").clone()],
        );
    }
    for bad_files in [
        json!({"target_event_id": id("evfbad1"), "status": "ready"}),
        json!({"target_event_id": id("evfbad2"), "status": "ready", "plan": null}),
        json!({"target_event_id": id("evfbad3"), "status": "ready", "plan": []}),
        json!({"target_event_id": id("evfbad4"), "status": "ready", "plan": "bad"}),
    ] {
        assert_private(
            "files.preview_reversal",
            json!({}),
            vec![bad_files.as_object().expect("obj").clone()],
        );
    }

    // Real keeper_files_api::reversal::Preview shape: purely private, mixed, and unheard WireOp
    let files_priv = json!({
        "target_event_id": id("evfpriv"),
        "status": "ready",
        "plan": [{"op": "delete", "id": id("props"), "expected_revision": "1"}],
        "code": null,
        "detail": null
    })
    .as_object()
    .expect("files priv")
    .clone();
    assert_private("files.preview_reversal", json!({}), vec![files_priv]);

    let files_mixed = json!({
        "target_event_id": id("evfmix"),
        "status": "ready",
        "plan": [
            {"op": "delete", "id": id("open"), "expected_revision": "1"},
            {"op": "delete", "id": id("props"), "expected_revision": "1"}
        ],
        "code": null,
        "detail": null
    })
    .as_object()
    .expect("files mixed")
    .clone();
    assert_private("files.preview_reversal", json!({}), vec![files_mixed]);

    let files_unheard = json!({
        "target_event_id": id("evfunh"),
        "status": "ready",
        "plan": [{"op": "delete", "id": id("nheard"), "expected_revision": "1"}],
        "code": null,
        "detail": null
    })
    .as_object()
    .expect("files unheard")
    .clone();
    assert_private("files.preview_reversal", json!({}), vec![files_unheard]);

    // Purely open graph.preview_reversal passes through untouched
    let graph_open = json!({
        "target_event_id": id("evgopen"),
        "outcome": "ready",
        "reason": null,
        "detail": null,
        "expected": [
            {"entity_type": "node", "id": id("nopen"), "revision": "1", "lifecycle_revision": "1"}
        ],
        "plan": {
            "target_event_id": id("evgopen"),
            "target_delta_digest": "d",
            "target_graph_seq": "1",
            "retained": [],
            "ops": [{"entity_type": "node", "entity_id": id("nopen"), "operation": "update"}]
        }
    })
    .as_object()
    .expect("graph open")
    .clone();
    *world.tables.remote.lock().expect("remote") = vec![graph_open.clone()];
    let open_graph = world
        .lesser()
        .replica
        .remote_query(
            "graph.preview_reversal",
            json!({"version": 1, "context_id": null, "event_id": id("evgopen")}),
        )
        .expect("open graph.preview_reversal passes");
    assert_eq!(open_graph.len(), 1);

    // Absent event in files.preview_reversal passes through (not falsely rejected as private)
    let absent_ev = id("evabsent");
    let files_absent = json!({
        "target_event_id": absent_ev,
        "status": "conflict",
        "plan": [],
        "code": "conflict",
        "detail": {"entity_id": absent_ev, "precondition": "absent"}
    })
    .as_object()
    .expect("absent")
    .clone();
    *world.tables.remote.lock().expect("remote") = vec![files_absent.clone()];
    let got_absent = world
        .lesser()
        .replica
        .remote_query(
            "files.preview_reversal",
            json!({"version": 1, "event_id": absent_ev}),
        )
        .expect("absent-event files.preview_reversal must pass through");
    assert_eq!(got_absent.len(), 1);

    // Entry-absent conflict (3-key detail / unheard entry_id) is still rejected as private
    let files_unheard_absent = json!({
        "target_event_id": absent_ev,
        "status": "conflict",
        "plan": [],
        "code": "conflict",
        "detail": {"entity_id": id("nheard"), "precondition": "absent", "current_revision": "1"}
    })
    .as_object()
    .expect("unheard absent")
    .clone();
    assert_private(
        "files.preview_reversal",
        json!({"version": 1, "event_id": absent_ev}),
        vec![files_unheard_absent],
    );

    // Multi-row and zero-row preview responses both fail closed
    assert_private(
        "graph.preview_reversal",
        json!({}),
        vec![graph_open.clone(), graph_open],
    );
    assert_private("graph.preview_reversal", json!({}), Vec::new());
    assert_private("files.preview_reversal", json!({}), Vec::new());
}

#[test]
fn files_preview_reversal_catches_historical_rename_and_warms_open_revisions() {
    let tables = held();
    let shelf = Arc::new(Shelf::default());
    let door = Door::new(None, shelf.clone());

    let root = id("root");
    let renamed_id = id("renpriv");
    let open_id = id("openrev");

    let priv_bytes = b"Secret #private\n";
    let bin_bytes = b"\x89PNG\r\n\x1a\nopen";
    let open_v1 = b"Open revision 1\n";
    let open_v2 = b"Open revision 2\n";
    let priv_cid = content_id(priv_bytes);
    let bin_cid = content_id(bin_bytes);
    let open_v1_cid = content_id(open_v1);
    let open_v2_cid = content_id(open_v2);

    for (cid, bytes) in [
        (&priv_cid, priv_bytes.as_slice()),
        (&bin_cid, bin_bytes.as_slice()),
        (&open_v1_cid, open_v1.as_slice()),
        (&open_v2_cid, open_v2.as_slice()),
    ] {
        shelf
            .there
            .lock()
            .expect("there")
            .insert(cid.clone(), bytes.to_vec());
    }

    tables.put(
        "files_entries",
        json!({"id": root, "parent_id": root, "name": "notes", "kind": "dir",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live"}),
    );
    // Entry 1: was `note.md` with `#private`, renamed to `note.bin`, then replaced with open bytes.
    tables.put(
        "files_entries",
        json!({"id": renamed_id, "parent_id": root, "name": "note.bin", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": bin_cid, "size": bin_bytes.len()}),
    );
    // Entry 2: `open.md` created at v1 and replaced with v2; neither revision judged yet.
    tables.put(
        "files_entries",
        json!({"id": open_id, "parent_id": root, "name": "open.md", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": open_v2_cid, "size": open_v2.len()}),
    );

    let ev_priv_replace = id("evren3");
    let ev_open_replace = id("evopn2");
    let replica = Arc::new(ScriptedHistoryReplica {
        tables: tables.clone(),
        events: Mutex::new(vec![
            history_ev(
                1,
                &id("evren1"),
                json!([op_create_file(
                    &renamed_id,
                    &root,
                    "note.md",
                    &priv_cid,
                    priv_bytes.len(),
                )]),
            ),
            history_ev(
                2,
                &id("evren2"),
                json!([op_move_file(
                    &renamed_id,
                    &root,
                    1,
                    2,
                    "note.md",
                    "note.bin",
                    &priv_cid,
                )]),
            ),
            history_ev(
                3,
                &ev_priv_replace,
                json!([op_replace_file(
                    &renamed_id,
                    2,
                    3,
                    &priv_cid,
                    priv_bytes.len(),
                    &bin_cid,
                    bin_bytes.len(),
                )]),
            ),
            history_ev(
                4,
                &id("evopn1"),
                json!([op_create_file(
                    &open_id,
                    &root,
                    "open.md",
                    &open_v1_cid,
                    open_v1.len(),
                )]),
            ),
            history_ev(
                5,
                &ev_open_replace,
                json!([op_replace_file(
                    &open_id,
                    1,
                    2,
                    &open_v1_cid,
                    open_v1.len(),
                    &open_v2_cid,
                    open_v2.len(),
                )]),
            ),
        ]),
        head_seq: Mutex::new(5),
        empty_refresh: Mutex::new(false),
        trace: Mutex::new(Vec::new()),
        restore_on_second_page: Mutex::new(None),
        malformed_limit_49: Mutex::new(false),
    });
    let source = Source {
        database: DOMAIN.to_owned(),
        replica,
        actor: "ana".to_owned(),
        client: "cli".to_owned(),
    };
    let lesser = door.source(SERVER, &source);

    // Case 1 (historical rename bypass): restoring `priv_cid` onto `note.bin` MUST reject as private.
    *tables.remote.lock().expect("remote") = vec![json!({
        "target_event_id": ev_priv_replace,
        "status": "ready",
        "plan": [{
            "op": "replace",
            "id": renamed_id,
            "expected_revision": "3",
            "content_id": priv_cid,
            "size": priv_bytes.len(),
        }],
        "code": null,
        "detail": null
    })
    .as_object()
    .expect("preview")
    .clone()];
    let err = lesser
        .replica
        .remote_query(
            "files.preview_reversal",
            json!({"version": 1, "event_id": ev_priv_replace}),
        )
        .expect_err("restoring formerly-markdown private content onto .bin must reject");
    assert!(
        matches!(
            err,
            keeper_ports::ReplicaError::Rejected { ref code, .. } if code == crate::CODE
        ),
        "expected private rejection, got {err:?}"
    );

    // Case 2 (cold open historical revision): restoring unjudged open v1 onto unjudged open v2
    // warms both revisions and passes.
    *tables.remote.lock().expect("remote") = vec![json!({
        "target_event_id": ev_open_replace,
        "status": "ready",
        "plan": [{
            "op": "replace",
            "id": open_id,
            "expected_revision": "2",
            "content_id": open_v1_cid,
            "size": open_v1.len(),
        }],
        "code": null,
        "detail": null
    })
    .as_object()
    .expect("preview")
    .clone()];
    let rows = lesser
        .replica
        .remote_query(
            "files.preview_reversal",
            json!({"version": 1, "event_id": ev_open_replace}),
        )
        .expect("cold open historical Replace must warm and pass");
    assert_eq!(rows.len(), 1);

    // Case 3: a history that is empty, or ends before the plan's revision, proves nothing.
    let trunc_id = id("trncprv");
    let trunc_ev = id("evtrn2");
    tables.put(
        "files_entries",
        json!({"id": trunc_id, "parent_id": root, "name": "x.bin", "kind": "file",
            "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live",
            "content_id": priv_cid, "size": priv_bytes.len()}),
    );
    // 3a. Empty history page for `trunc_id` -> Restore MUST reject as private.
    *tables.remote.lock().expect("remote") = vec![json!({
        "target_event_id": trunc_ev,
        "status": "ready",
        "plan": [{"op": "restore", "id": trunc_id, "expected_revision": "2"}],
        "code": null,
        "detail": null
    })
    .as_object()
    .expect("preview")
    .clone()];
    let err = lesser
        .replica
        .remote_query(
            "files.preview_reversal",
            json!({"version": 1, "event_id": trunc_ev}),
        )
        .expect_err("empty files.history must fail closed on files.preview_reversal");
    assert!(matches!(
        err,
        keeper_ports::ReplicaError::Rejected { ref code, .. } if code == crate::CODE
    ));

    // 3b. Lagging/truncated history (only rev 1 `x.bin`, missing rev 2..4 where it was `.md`)
    // with `expected_revision: "4"` -> MUST reject as private.
    let fresh_door = Door::new(None, shelf.clone());
    let trunc_replica = Arc::new(ScriptedHistoryReplica {
        tables: tables.clone(),
        events: Mutex::new(vec![history_ev(
            1,
            &id("evtr1"),
            json!([op_create_file(
                &trunc_id,
                &root,
                "x.bin",
                &priv_cid,
                priv_bytes.len(),
            )]),
        )]),
        head_seq: Mutex::new(1),
        empty_refresh: Mutex::new(false),
        trace: Mutex::new(Vec::new()),
        restore_on_second_page: Mutex::new(None),
        malformed_limit_49: Mutex::new(false),
    });
    let trunc_source = Source {
        database: DOMAIN.to_owned(),
        replica: trunc_replica,
        actor: "ana".to_owned(),
        client: "cli".to_owned(),
    };
    *tables.remote.lock().expect("remote") = vec![json!({
        "target_event_id": trunc_ev,
        "status": "ready",
        "plan": [{"op": "restore", "id": trunc_id, "expected_revision": "4"}],
        "code": null,
        "detail": null
    })
    .as_object()
    .expect("preview")
    .clone()];
    let err = fresh_door
        .source(SERVER, &trunc_source)
        .replica
        .remote_query(
            "files.preview_reversal",
            json!({"version": 1, "event_id": trunc_ev}),
        )
        .expect_err("lagging files.history missing expected_revision must fail closed");
    assert!(matches!(
        err,
        keeper_ports::ReplicaError::Rejected { ref code, .. } if code == crate::CODE
    ));
}

#[test]
fn graph_preview_reversal_blocks_veiled_tags_once_marked_and_resource_node_id() {
    let world = World::five();
    let assert_private = |row: Value| {
        *world.tables.remote.lock().expect("remote") =
            vec![row.as_object().expect("preview").clone()];
        let err = world
            .lesser()
            .replica
            .remote_query("graph.preview_reversal", json!({}))
            .expect_err("graph.preview_reversal must reject");
        assert!(
            matches!(
                err,
                keeper_ports::ReplicaError::Rejected { ref code, .. } if code == crate::CODE
            ),
            "expected private rejection, got {err:?}"
        );
    };

    // Make a veiled Collection `veiled_col` containing private node `nprops` with model prose.
    let veiled_col = id("veiled");
    let veiled_content = id("vcntnt");
    let priv_tag = id("tpriv");
    let secret_tag = id("tsecrt");
    let once_node = id("oncen");
    world.tables.put(
        "kg_nodes",
        json!({"id": veiled_col, "kind": "Collection", "title": "Folder",
            "description": "AI summary of secret child", "lifecycle": "active",
            "properties": json!({"okf:generator": "okf.describe"}).to_string()}),
    );
    world.tables.put(
        "kg_edges",
        json!({"id": id("evld"), "from_id": veiled_col, "to_id": id("nprops"),
            "type": "contains", "lifecycle": "active"}),
    );
    world.tables.put(
        "kg_contents",
        json!({"id": veiled_content, "owner_node_id": veiled_col,
            "body": json!({"inline_text": "AI summary"}).to_string(),
            "generated_by": "okf.describe"}),
    );
    world
        .tables
        .put("kg_tags", json!({"id": priv_tag, "text": "private"}));
    world.tables.put(
        "kg_tags",
        json!({"id": secret_tag, "text": "secret-client"}),
    );
    world.tables.put(
        "kg_node_tags",
        json!({"node_id": id("nprops"), "tag_id": secret_tag}),
    );
    // `once_node` is currently open, but `kg_event_ops` records it once had `#private`.
    world.tables.put(
        "kg_nodes",
        json!({"id": once_node, "kind": "Resource", "title": "Sanitized", "lifecycle": "active"}),
    );
    world.tables.put(
        "kg_event_ops",
        json!({"id": id("oponc"), "event_id": id("evonc"), "entity_type": "node_tag",
            "entity_id": once_node, "operation": "create",
            "after_value": json!({"node_id": once_node, "tag_id": priv_tag}).to_string()}),
    );

    // A veiled folder's generated content in `plan.ops` / `plan.retained` (without `generated_by`)
    assert_private(json!({
        "target_event_id": id("evv1"),
        "outcome": "ready",
        "reason": null,
        "detail": null,
        "expected": [],
        "plan": {
            "target_event_id": id("evv1"),
            "target_delta_digest": "d",
            "target_graph_seq": "1",
            "retained": [{"id": veiled_content, "owner_node_id": veiled_col, "revision": "1",
                "body": {"inline_text": "leaked AI summary"}}],
            "ops": [{"entity_type": "node", "entity_id": veiled_col, "operation": "update",
                "before_value": {"id": veiled_col, "title": "Folder", "lifecycle": "active",
                    "description": null},
                "after_value": {"id": veiled_col, "title": "Folder", "lifecycle": "active",
                    "description": null}}]
        }
    }));

    // A veiled folder's `description` / `okf:generated_title` in `before_value`/`after_value`
    assert_private(json!({
        "target_event_id": id("evv2"),
        "outcome": "ready",
        "reason": null,
        "detail": null,
        "expected": [],
        "plan": {
            "target_event_id": id("evv2"),
            "target_delta_digest": "d",
            "target_graph_seq": "1",
            "retained": [],
            "ops": [{"entity_type": "node", "entity_id": veiled_col, "operation": "update",
                "before_value": {"id": veiled_col, "title": "Folder", "lifecycle": "active",
                    "description": "AI summary mentioning secret child"},
                "after_value": {"id": veiled_col, "title": "Folder", "lifecycle": "active",
                    "description": null}}]
        }
    }));

    // Re-applying `#private` tag (`tag_id` in `hidden.marks`)
    assert_private(json!({
        "target_event_id": id("evt1"),
        "outcome": "ready",
        "reason": null,
        "detail": null,
        "expected": [],
        "plan": {
            "target_event_id": id("evt1"),
            "target_delta_digest": "d",
            "target_graph_seq": "1",
            "retained": [],
            "ops": [{"entity_type": "node_tag", "entity_id": null, "operation": "create",
                "after_value": {"id": null, "node_id": id("nopen"), "tag_id": priv_tag}}]
        }
    }));

    // A private-only tag in `plan.retained`
    assert_private(json!({
        "target_event_id": id("evt2"),
        "outcome": "ready",
        "reason": null,
        "detail": null,
        "expected": [],
        "plan": {
            "target_event_id": id("evt2"),
            "target_delta_digest": "d",
            "target_graph_seq": "1",
            "retained": [{"id": secret_tag, "text": "secret-client"}],
            "ops": [{"entity_type": "node", "entity_id": id("nopen"), "operation": "update"}]
        }
    }));

    // A node that had the mark once
    assert_private(json!({
        "target_event_id": id("evt3"),
        "outcome": "ready",
        "reason": null,
        "detail": null,
        "expected": [],
        "plan": {
            "target_event_id": id("evt3"),
            "target_delta_digest": "d",
            "target_graph_seq": "1",
            "retained": [],
            "ops": [{"entity_type": "node", "entity_id": once_node, "operation": "update"}]
        }
    }));

    // An unheard `tag_id`
    assert_private(json!({
        "target_event_id": id("evt4"),
        "outcome": "ready",
        "reason": null,
        "detail": null,
        "expected": [],
        "plan": {
            "target_event_id": id("evt4"),
            "target_delta_digest": "d",
            "target_graph_seq": "1",
            "retained": [],
            "ops": [{"entity_type": "node_tag", "entity_id": null, "operation": "create",
                "after_value": {"id": null, "node_id": id("nopen"), "tag_id": id("tunhrd")}}]
        }
    }));

    // An unheard `resource_node_id` in `kg_contents` reference body
    assert_private(json!({
        "target_event_id": id("evr1"),
        "outcome": "ready",
        "reason": null,
        "detail": null,
        "expected": [],
        "plan": {
            "target_event_id": id("evr1"),
            "target_delta_digest": "d",
            "target_graph_seq": "1",
            "retained": [{"id": id("cntref"), "owner_node_id": id("nopen"), "revision": "1",
                "body": {"reference": {"resource_node_id": id("nheard"), "observed_revision": "1"}}}],
            "ops": [{"entity_type": "node", "entity_id": id("nopen"), "operation": "update"}]
        }
    }));
}

/// One rule for every id of a graph reversal's preview, whichever field it stands in.
#[test]
fn a_graph_preview_passes_only_when_all_it_names_and_quotes_is_open() {
    let world = World::five();
    let ask = |plan: Value| {
        let event = id("evrule");
        let mut whole = json!({"target_event_id": event, "target_delta_digest": "d",
            "target_graph_seq": "1", "retained": [], "ops": []});
        for (key, value) in plan.as_object().expect("a plan") {
            whole[key] = value.clone();
        }
        let row = json!({"target_event_id": event, "outcome": "ready", "reason": null,
            "detail": null, "expected": [], "plan": whole});
        *world.tables.remote.lock().expect("remote") =
            vec![row.as_object().expect("a row").clone()];
        let asked = json!({"version": 1, "context_id": null, "event_id": event});
        let lesser = world.lesser();
        lesser.replica.remote_query("graph.preview_reversal", asked)
    };
    let open = |what: &str, plan: Value| assert_eq!(ask(plan).expect(what).len(), 1, "{what}");
    let shut = |what: &str, plan: Value| match ask(plan) {
        Err(keeper_ports::ReplicaError::Rejected { code, .. }) => {
            assert_eq!(code, crate::CODE, "{what}");
        }
        other => panic!("{what}: {other:?}"),
    };
    // A collection over something private, with no word a model wrote on it now.
    let holding = id("hldcol");
    world.tables.put(
        "kg_nodes",
        json!({"id": holding, "kind": "Collection", "title": "Folder", "lifecycle": "active",
            "properties": "{}"}),
    );
    world.tables.put(
        "kg_edges",
        json!({"id": id("hldedg"), "from_id": holding, "to_id": id("nprops"),
            "type": "contains", "lifecycle": "active"}),
    );
    world.tables.put(
        "kg_contents",
        json!({"id": id("hldtxt"), "owner_node_id": holding, "body": "{}"}),
    );
    world.tables.put(
        "kg_contents",
        json!({"id": id("opntxt"), "owner_node_id": id("nopen"), "body": "{}"}),
    );
    let node = |of: &str, image: Value| {
        json!({"ops": [{"entity_type": "node", "entity_id": of, "operation": "update",
            "after_value": image}]})
    };

    // What a describer wrote, put back over a folder whose node says no more that it was made.
    shut(
        "a holding collection's words",
        node(
            &holding,
            json!({"id": holding, "title": "Folder", "description": "of the member",
                "properties": {"okf:generator": "okf.describe"}}),
        ),
    );
    shut(
        "a holding collection's text",
        json!({"ops": [{"entity_type": "content", "entity_id": id("hldtxt"), "operation": "update",
            "after_value": {"id": id("hldtxt"), "owner_node_id": holding, "body": {"inline_text": "x"}}}]}),
    );
    for (what, properties) in [
        (
            "an unheard text",
            json!({"okf:summary": {"$ref": {"entity_type": "content", "id": id("nheard")}}}),
        ),
        (
            "a holding collection's text by its id",
            json!({"okf:summary": {"$ref": {"entity_type": "content", "id": id("hldtxt")}}}),
        ),
        (
            "an id in a field nobody knows",
            json!({"later": [{"whose": id("nheard")}]}),
        ),
    ] {
        shut(
            what,
            node(
                &id("nopen"),
                json!({"id": id("nopen"), "properties": properties}),
            ),
        );
    }
    shut(
        "an unheard source of a description",
        node(
            &id("nopen"),
            json!({"id": id("nopen"), "description_source_id": id("nheard")}),
        ),
    );
    shut(
        "a relation to something unheard",
        json!({"ops": [{"entity_type": "edge", "entity_id": id("newedg"), "operation": "create",
            "after_value": {"id": id("newedg"), "from_id": id("nopen"), "to_id": id("nheard")}}]}),
    );

    open(
        "a person's own properties and an open text",
        node(
            &id("nopen"),
            json!({"id": id("nopen"), "description_source_id": id("opntxt"),
                "properties": {"citation": {"id": "c-1", "text": "hello"}}}),
        ),
    );
    // The relation is in no row any more, or not yet. Its ends are, and a folder may be one.
    open(
        "a relation that comes back",
        json!({"ops": [{"entity_type": "edge", "entity_id": id("oldedg"), "operation": "create",
            "after_value": {"id": id("oldedg"), "from_id": holding, "to_id": id("nopen")}}]}),
    );
}

/// The rows here may be older than the server's, and what a file was once is in no row at all.
#[test]
fn a_file_preview_asks_for_every_text_the_file_ever_held() {
    let tables = held();
    let shelf = Arc::new(Shelf::default());
    let (root, file) = (id("root"), id("wasopn"));
    let (open, private) = (b"hello\n".as_slice(), b"secret #private\n".as_slice());
    let (open_cid, private_cid) = (content_id(open), content_id(private));
    for (content, bytes) in [(&open_cid, open), (&private_cid, private)] {
        let mut there = shelf.there.lock().expect("there");
        there.insert(content.clone(), bytes.to_vec());
    }
    let entry = |id: &str, name: &str, kind: &str| {
        json!({"id": id, "parent_id": root, "name": name, "kind": kind, "domain": DOMAIN,
            "drive_key": "mine/notes", "lifecycle": "live"})
    };
    tables.put("files_entries", entry(&root, "notes", "dir"));
    let mut row = entry(&file, "doc.md", "file");
    row["content_id"] = json!(open_cid);
    row["size"] = json!(open.len());
    tables.put("files_entries", row);
    let ask = |events: Vec<Value>, status: &str, step: Value| {
        let seq = events.len() as u128;
        let replica = Arc::new(ScriptedHistoryReplica {
            tables: tables.clone(),
            events: Mutex::new(events),
            head_seq: Mutex::new(seq),
            empty_refresh: Mutex::new(false),
            trace: Mutex::new(Vec::new()),
            restore_on_second_page: Mutex::new(None),
            malformed_limit_49: Mutex::new(false),
        });
        let source = Source {
            database: DOMAIN.to_owned(),
            replica,
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let event = id("evasked");
        let row = json!({"target_event_id": event, "status": status, "plan": [step],
            "code": null, "detail": null});
        *tables.remote.lock().expect("remote") = vec![row.as_object().expect("a row").clone()];
        let door = Door::new(None, shelf.clone());
        let lesser = door.source(SERVER, &source);
        let asked = json!({"version": 1, "event_id": event});
        lesser.replica.remote_query("files.preview_reversal", asked)
    };
    let made = |name: &str, content: &str, size: usize| {
        history_ev(
            1,
            &id("evone"),
            json!([op_create_file(&file, &root, name, content, size)]),
        )
    };
    let replaced = |seq: u128, event: &str, from: (&str, usize), to: (&str, usize)| {
        let step = op_replace_file(&file, seq - 1, seq, from.0, from.1, to.0, to.1);
        history_ev(seq, &id(event), json!([step]))
    };
    let (o, p) = (
        (open_cid.as_str(), open.len()),
        (private_cid.as_str(), private.len()),
    );
    let is_shut = |answer: Result<Vec<serde_json::Map<String, Value>>, _>| matches!(answer, Err(keeper_ports::ReplicaError::Rejected { code, .. }) if code == crate::CODE);

    // The row here still has the open text; at the server the file is private since.
    let back = json!({"op": "replace", "id": file, "expected_revision": "2",
        "content_id": open_cid, "size": open.len()});
    let events = vec![made("doc.md", o.0, o.1), replaced(2, "evtwo", o, p)];
    assert!(is_shut(ask(events, "ready", back)));

    // Open now under a name of its own; the plan would give it the one it had when it was private.
    let renamed = json!({"op": "move", "id": file, "expected_revision": "2", "parent_id": root,
        "name": "diagnosis.md"});
    let events = vec![
        made("diagnosis.md", p.0, p.1),
        history_ev(
            2,
            &id("evtwo"),
            json!([op_move_file(
                &file,
                &root,
                1,
                2,
                "diagnosis.md",
                "doc.md",
                p.0
            )]),
        ),
        replaced(3, "evthr", p, o),
    ];
    assert!(is_shut(ask(events, "conflict", renamed.clone())));

    // The same of a file that was open all along.
    let events = vec![
        made("diagnosis.md", o.0, o.1),
        history_ev(
            2,
            &id("evtwo"),
            json!([op_move_file(
                &file,
                &root,
                1,
                2,
                "diagnosis.md",
                "doc.md",
                o.0
            )]),
        ),
    ];
    assert_eq!(ask(events, "ready", renamed).expect("open").len(), 1);
}

/// One drive with its history at the server, for the previews of its reversals.
struct Drive {
    tables: Arc<Tables>,
    shelf: Arc<Shelf>,
    door: Door,
}

impl Drive {
    fn new() -> Self {
        let (tables, shelf) = (held(), Arc::new(Shelf::default()));
        let door = Door::new(None, shelf.clone());
        let drive = Self {
            tables,
            shelf,
            door,
        };
        drive.entry("root", "notes", "root", None);
        drive
    }
    /// An entry as the rows here have it: a file with a text, a folder without.
    fn entry(&self, name: &str, called: &str, parent: &str, text: Option<&(String, usize)>) {
        let kind = if text.is_some() { "file" } else { "dir" };
        let mut row = json!({"id": id(name), "parent_id": id(parent), "name": called,
            "kind": kind, "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "live"});
        if let Some((content, size)) = text {
            row["content_id"] = json!(content);
            row["size"] = json!(size);
        }
        self.tables.put("files_entries", row);
    }
    /// `many` open texts, at the server and not yet here.
    fn texts(&self, of: &str, many: usize) -> Vec<(String, usize)> {
        let text = |n: usize| {
            let text = format!("an open text {n} of {of}\n").into_bytes();
            let content = content_id(&text);
            let size = text.len();
            let mut there = self.shelf.there.lock().expect("there");
            there.insert(content.clone(), text);
            (content, size)
        };
        (0..many).map(text).collect()
    }
    /// What the server answers to a preview with the steps `plan`, when it has `steps` for a history.
    fn preview(
        &self,
        steps: Vec<Value>,
        plan: Value,
    ) -> Result<Vec<serde_json::Map<String, Value>>, keeper_ports::ReplicaError> {
        let events: Vec<Value> = (1..)
            .zip(steps)
            .map(|(seq, step)| history_ev(seq, &id(&format!("ev{seq:04}")), json!([step])))
            .collect();
        let seq = events.len() as u128;
        let source = Source {
            database: DOMAIN.to_owned(),
            replica: Arc::new(ScriptedHistoryReplica {
                tables: self.tables.clone(),
                events: Mutex::new(events),
                head_seq: Mutex::new(seq),
                empty_refresh: Mutex::new(false),
                trace: Mutex::new(Vec::new()),
                restore_on_second_page: Mutex::new(None),
                malformed_limit_49: Mutex::new(false),
            }),
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let event = id("evasked");
        let row = json!({"target_event_id": event, "status": "ready", "plan": plan,
            "code": null, "detail": null});
        *self.tables.remote.lock().expect("remote") = vec![row.as_object().expect("a row").clone()];
        let asked = json!({"version": 1, "event_id": event});
        let lesser = self.door.source(SERVER, &source);
        lesser.replica.remote_query("files.preview_reversal", asked)
    }
}

/// The steps that gave the file `name` each of `texts`, one after the other.
fn given(name: &str, texts: &[(String, usize)]) -> Vec<Value> {
    let (first, size) = &texts[0];
    let called = format!("{name}.md");
    let made = op_create_file(&id(name), &id("root"), &called, first, *size);
    let next = (1..).zip(texts.windows(2)).map(|(revision, pair)| {
        let [from, to] = pair else { unreachable!() };
        op_replace_file(
            &id(name),
            revision,
            revision + 1,
            &from.0,
            from.1,
            &to.0,
            to.1,
        )
    });
    std::iter::once(made).chain(next).collect()
}

/// The step back from the last of `texts` to the one before it.
fn back(name: &str, texts: &[(String, usize)]) -> Value {
    let (content, size) = &texts[texts.len() - 2];
    json!({"op": "replace", "id": id(name), "expected_revision": texts.len().to_string(),
        "content_id": content, "size": size})
}

#[test]
fn an_open_file_is_previewed_at_once_however_many_texts_it_had() {
    let drive = Drive::new();
    let texts = drive.texts("many", 40);
    drive.entry("many", "many.md", "root", texts.last());
    let answer = drive.preview(given("many", &texts), json!([back("many", &texts)]));
    assert_eq!(answer.expect("the first call answers").len(), 1);

    // Nine files that were changed together.
    let drive = Drive::new();
    let (mut steps, mut plan) = (Vec::new(), Vec::new());
    for name in ["fa", "fb", "fc", "fd", "fe", "ff", "fg", "fh", "fj"] {
        let texts = drive.texts(name, 2);
        drive.entry(name, &format!("{name}.md"), "root", texts.last());
        steps.extend(given(name, &texts));
        plan.push(back(name, &texts));
    }
    let answer = drive.preview(steps, json!(plan));
    assert_eq!(answer.expect("the first call answers").len(), 1);
}

#[test]
fn an_earlier_text_that_cannot_be_read_is_said_to_be_that_and_not_private() {
    let drive = Drive::new();
    let texts = drive.texts("many", 3);
    drive.shelf.there.lock().expect("there").remove(&texts[0].0);
    drive.entry("many", "many.md", "root", texts.last());
    let error = drive
        .preview(given("many", &texts), json!([back("many", &texts)]))
        .expect_err("nobody knows what it said");
    assert!(
        matches!(&error, keeper_ports::ReplicaError::Remote { code, retryable: true, .. } if code == "history_unread"),
        "{error:?}"
    );
}

/// The rows here still have the file where it lay; at the server it was moved among what is private.
#[test]
fn a_file_that_lies_in_a_private_folder_by_now_is_not_previewed() {
    for (folder, is_open) in [("open", true), ("shut", false), ("new", false)] {
        let drive = Drive::new();
        let texts = drive.texts("many", 2);
        drive.entry("many", "many.md", "root", texts.last());
        drive.entry("open", "Open", "root", None);
        drive.entry("shut", "Shut", "root", None);
        for (table, row) in [
            (
                "kg_nodes",
                json!({"id": id("nshut"), "kind": "Collection", "title": "Shut",
                "properties": {}, "lifecycle": "active"}),
            ),
            (
                "kg_file_refs",
                json!({"entry_id": id("shut"), "graph": DOMAIN,
                "node_id": id("nshut"), "node_kind": "Collection"}),
            ),
            (
                "kg_tags",
                json!({"id": id("tmark"), "graph": DOMAIN, "text": "private"}),
            ),
            (
                "kg_node_tags",
                json!({"id": "nt", "graph": DOMAIN, "node_id": id("nshut"),
                "tag_id": id("tmark")}),
            ),
        ] {
            drive.tables.put(table, row);
        }
        let mut steps = given("many", &texts);
        let mut moved = op_move_file(
            &id("many"),
            &id("root"),
            2,
            3,
            "many.md",
            "many.md",
            &texts[1].0,
        );
        moved["after_value"]["parent_id"] = json!(id(folder));
        steps.push(moved);
        let answer = drive.preview(steps, json!([back("many", &texts)]));
        assert_eq!(answer.is_ok(), is_open, "{folder}: {answer:?}");
    }
}

/// A recording's note names its session, and a person may write any id into a note's properties.
#[test]
fn an_id_in_a_notes_own_properties_shuts_its_node_only_when_it_is_left_out() {
    let world = World::five();
    let ask = |of: &str| {
        let event = id("evown");
        let row = json!({"target_event_id": event, "outcome": "ready", "reason": null,
            "detail": null, "expected": [], "plan": {"target_event_id": event,
                "target_delta_digest": "d", "target_graph_seq": "1", "retained": [],
                "ops": [{"entity_type": "node", "entity_id": id("nopen"), "operation": "update",
                    "after_value": {"id": id("nopen"), "title": "Standup",
                        "properties": {"okf:extra": {"session": of}}}}]}});
        *world.tables.remote.lock().expect("remote") =
            vec![row.as_object().expect("a row").clone()];
        let asked = json!({"version": 1, "context_id": null, "event_id": event});
        let lesser = world.lesser();
        lesser.replica.remote_query("graph.preview_reversal", asked)
    };
    let session = format!("{}-{}", id("device"), id("sessin"));
    assert_eq!(ask(&session).expect("a session is no secret").len(), 1);
    assert!(ask(&id("nprops")).is_err());
    assert!(ask(&format!("{}-{}", id("device"), id("nprops"))).is_err());
}

/// Only a note's own properties are that: the same key anywhere else is no way to name a thing.
#[test]
fn the_name_of_a_notes_own_properties_excuses_nothing_elsewhere() {
    let world = World::five();
    let event = id("evels");
    let row = json!({"target_event_id": event, "outcome": "ready", "reason": null,
        "detail": {"okf:extra": id("nobody")}, "expected": [], "plan": {"target_event_id": event,
            "target_delta_digest": "d", "target_graph_seq": "1", "retained": [],
            "ops": [{"entity_type": "node", "entity_id": id("nopen"), "operation": "update",
                "after_value": {"id": id("nopen"), "title": "Standup"}}]}});
    *world.tables.remote.lock().expect("remote") = vec![row.as_object().expect("a row").clone()];
    let asked = json!({"version": 1, "context_id": null, "event_id": event});
    let lesser = world.lesser();
    assert!(lesser
        .replica
        .remote_query("graph.preview_reversal", asked)
        .is_err());
}

/// The rows that make the folder `name` a private one.
fn shut(name: &str) -> [(String, Value); 4] {
    let (node, tag) = (id(&format!("n{name}")), id("tmark"));
    [
        (
            "kg_nodes",
            json!({"id": node, "kind": "Collection", "title": "Shut",
                "properties": {}, "lifecycle": "active"}),
        ),
        (
            "kg_file_refs",
            json!({"entry_id": id(name), "graph": DOMAIN,
                "node_id": node, "node_kind": "Collection"}),
        ),
        (
            "kg_tags",
            json!({"id": tag, "graph": DOMAIN, "text": "private"}),
        ),
        (
            "kg_node_tags",
            json!({"id": "nt", "graph": DOMAIN, "node_id": node, "tag_id": tag}),
        ),
    ]
    .map(|(table, row)| (table.to_owned(), row))
}

fn is_unread(answer: &Result<Vec<Map<String, Value>>, keeper_ports::ReplicaError>) -> bool {
    matches!(answer, Err(keeper_ports::ReplicaError::Remote { code, retryable: true, .. })
        if code == crate::UNREAD)
}

/// A folder that was marked, or moved among what is private, says so in rows that may not have come
/// yet: a preview waits for a whole round with the server.
#[test]
fn a_preview_waits_until_the_rows_here_are_as_new_as_the_servers() {
    let texts_in = |drive: &Drive| {
        let texts = drive.texts("file", 2);
        drive.entry("folder", "Folder", "root", None);
        drive.entry("file", "file.md", "folder", texts.last());
        let mut steps = given("file", &texts);
        steps[0]["after_value"]["parent_id"] = json!(id("folder"));
        (steps, json!([back("file", &texts)]))
    };
    let drive = Drive::new();
    let (steps, plan) = texts_in(&drive);
    let ask = || drive.preview(steps.clone(), plan.clone());
    assert_eq!(ask().expect("all of it is here").len(), 1);

    drive.tables.is_unheard.store(true, Ordering::SeqCst);
    let answer = ask();
    assert!(
        is_unread(&answer),
        "the server answers no round: {answer:?}"
    );
    std::thread::scope(|all| {
        all.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(60));
            drive.tables.is_unheard.store(false, Ordering::SeqCst);
        });
        assert_eq!(ask().expect("it came while it was waited for").len(), 1);
    });

    // The mark is at the server, and the row here is as it was.
    *drive.tables.coming.lock().expect("coming") = shut("folder").to_vec();
    let error = ask().expect_err("the round brings the mark");
    assert!(
        matches!(&error, keeper_ports::ReplicaError::Rejected { code, .. } if code == crate::CODE),
        "{error:?}"
    );

    // A device that was not given the rows cannot tell.
    let drive = Drive::new();
    let (steps, plan) = texts_in(&drive);
    drive.tables.granted.lock().expect("granted").clear();
    let answer = drive.preview(steps, plan);
    assert!(is_unread(&answer), "{answer:?}");
}

/// A deleted file is as good as any: its text is read when a preview needs it.
#[test]
fn a_deletion_of_a_file_nobody_read_here_can_be_undone() {
    for (said, is_open) in [("Words.\n", true), ("Words #private\n", false)] {
        let drive = Drive::new();
        let mut texts = drive.texts("gone", 1);
        let last = said.as_bytes().to_vec();
        texts.push((content_id(&last), last.len()));
        let mut there = drive.shelf.there.lock().expect("there");
        there.insert(texts[1].0.clone(), last);
        drop(there);
        let (content, size) = &texts[1];
        drive.tables.put(
            "files_entries",
            json!({"id": id("gone"), "parent_id": id("root"), "name": "gone.md", "kind": "file",
                "domain": DOMAIN, "drive_key": "mine/notes", "lifecycle": "deleted",
                "content_id": content, "size": size}),
        );
        let mut steps = given("gone", &texts);
        steps.push(op_delete_file(&id("gone"), 2, content));
        let plan = json!([{"op": "restore", "id": id("gone"), "expected_revision": "3"}]);
        for asked in ["the first time", "and again"] {
            let answer = drive.preview(steps.clone(), plan.clone());
            assert_eq!(answer.is_ok(), is_open, "{said:?} {asked}: {answer:?}");
            assert!(!is_unread(&answer), "{said:?} {asked}: {answer:?}");
        }
    }
}

/// The text an open file has now is like its earlier ones: not to be had is not private.
#[test]
fn a_present_text_that_cannot_be_read_is_said_to_be_that_and_not_private() {
    let drive = Drive::new();
    let texts = drive.texts("file", 2);
    drive.shelf.there.lock().expect("there").remove(&texts[1].0);
    drive.entry("file", "file.md", "root", texts.last());
    let answer = drive.preview(given("file", &texts), json!([back("file", &texts)]));
    assert!(is_unread(&answer), "{answer:?}");
}

/// One text that cannot be read does not make another, which is private, a thing to ask for again.
#[test]
fn a_file_known_to_be_private_is_said_to_be_that_whatever_else_cannot_be_read() {
    let drive = Drive::new();
    let mut texts = drive.texts("file", 3);
    let private = b"one #private\n".to_vec();
    texts[1] = (content_id(&private), private.len());
    let mut there = drive.shelf.there.lock().expect("there");
    there.insert(texts[1].0.clone(), private);
    there.remove(&texts[0].0);
    drop(there);
    drive.entry("file", "file.md", "root", texts.last());
    for asked in ["the first time", "and again"] {
        let error = drive
            .preview(given("file", &texts), json!([back("file", &texts)]))
            .expect_err(asked);
        assert!(
            matches!(&error, keeper_ports::ReplicaError::Rejected { code, .. } if code == crate::CODE),
            "{asked}: {error:?}"
        );
    }
}

/// A list of paths names a file as well as a field does.
#[test]
fn a_private_files_path_is_in_no_list_of_an_answer() {
    let world = World::new();
    world.folder("docs", "root", "Docs");
    world.named("dopen", "open.md", "docs", "Words.\n", true);
    world.named("dshut", "shut.md", "docs", "Words. #private\n", true);
    let without = |answer: Value| {
        let told = world.door.without(SERVER, &world.source, answer);
        told.expect("the rows are read")
    };
    let told = without(json!({"pinned": {
        "arrived": ["Docs/open.md", "Docs/shut.md", "docs/SHUT.md"],
        "failed": [["Docs/shut.md", "offline"], ["Docs/open.md", "offline"]],
        "links": ["https://example.org/Docs/shut.md"],
        "tags": ["Docs/shut.md"],
    }}));
    let open = json!({"pinned": {
        "arrived": ["Docs/open.md"],
        "failed": [["Docs/open.md", "offline"]],
        "links": ["https://example.org/Docs/shut.md"],
        "tags": ["Docs/shut.md"],
    }});
    assert_eq!(told, Some(open));
}

/// In a list of paths a file of the drive's root stands by its name alone, and why something failed
/// is a sentence like any other.
#[test]
fn a_private_file_of_the_root_is_in_no_list_of_paths_and_in_no_error() {
    let world = World::new();
    world.named("dwill", "testament", "root", "Words.\n", true);
    world.named("dopen", "readme", "root", "Words.\n", true);
    for (table, row) in shut("dwill") {
        world.tables.put(&table, row);
    }
    let without = |answer: Value| {
        let told = world.door.without(SERVER, &world.source, answer);
        told.expect("the rows are read")
    };
    let told = without(json!({"pinned": {
        "arrived": ["testament", "readme"],
        "left_out": ["Testament"],
        "tags": ["testament"],
    }}));
    let open = json!({"pinned": {"arrived": ["readme"], "left_out": [], "tags": ["testament"]}});
    assert_eq!(told, Some(open));
    world.named("dshut", "shut.md", "root", "Words. #private\n", true);
    let (entry, content) = (id("dshut"), content_id(b"Words. #private\n"));
    for named in ["shut.md", &entry, &content] {
        for key in ["detail", "error"] {
            let failed = json!({"card": {"ok": false, key: format!("it is of ({named}).")}});
            assert_eq!(without(failed), None, "{key}: {named}");
        }
    }
}

/// A sentence names a private file by its whole path. Another file whose path only ends or begins like
/// it is not it: what is wrong with that one is told.
#[test]
fn a_sentence_names_a_private_file_by_its_whole_path_alone() {
    let world = World::new();
    world.named("dshut", "a.md", "root", "Words. #private\n", true);
    let door = &world.door;
    let is_told = |sentence: &str| {
        let answer = json!({"ok": false, "error": sentence});
        let told = door.without(SERVER, &world.source, answer);
        told.expect("the rows are read").is_some()
    };
    for named in [
        "not found: a.md",
        "a.md is left out.",
        "It is of A.MD.",
        "(a.md)",
        "a.md/ is no folder",
        "a.md's text",
        "storage: /home/ada/My Notes/a.md: no space",
        "storage: \"/home/ada/a.md\"",
        "~/Notes/a.md is open",
        "\u{65e0}\u{6cd5}\u{6253}\u{5f00}a.md\u{6587}\u{4ef6}",
        "data.md and a.md",
        "- a.md",
        "-a.md",
        "Read _a.md_ and wrote it anew",
        "__a.md__",
        "_notes/a.md_",
        "_I rewrote a.md._",
        "__Done: a.md.__",
        "I rewrote a.md...and more",
        "_-a.md_",
        "[x,/home/ada/Drive/a.md]",
        "<b>/home/ada/Drive/a.md</b>",
        "path=/home/ada/Drive/a.md",
        "open(\"/home/ada/Drive/a.md\")",
    ] {
        assert!(!is_told(named), "{named}");
    }
    assert!(!is_told("NOTES/a.md is gone"));
    for other in [
        "not found: data.md",
        "not found: a.mdx",
        "a.md.bak is there",
        "work/a.md is there",
        "My Work/a.md is there",
        "2026-a.md is there",
        "x.a.md is there",
        "za_a.md, \u{107}a.md",
        "a.md_old, _za_a.md_",
        "pre-a.md",
    ] {
        assert!(is_told(other), "{other}");
    }
}

/// A list of paths is of the drive whose name stands beside it: the open file of one drive is no
/// private one of another, though both have the same path. Without a name it is of any.
#[test]
fn a_list_of_paths_is_of_the_drive_it_stands_beside() {
    let world = World::new();
    world.named("dshut", "diary.md", "root", "Words. #private\n", true);
    let without = |answer: Value| {
        let told = world.door.without(SERVER, &world.source, answer);
        told.expect("the rows are read")
    };
    let report = |drive: &str, arrived: &[&str]| {
        json!({"drive": drive, "arrived": arrived, "left_out": arrived,
            "failed": arrived.iter().map(|path| json!([path, "offline"])).collect::<Vec<_>>()})
    };
    let other = report("another", &["diary.md"]);
    assert_eq!(without(other.clone()), Some(other.clone()));
    assert_eq!(
        without(json!({ "passes": [other.clone()] })),
        Some(json!({ "passes": [other] }))
    );
    assert_eq!(
        without(report("notes", &["diary.md"])),
        Some(report("notes", &[]))
    );
    // What was let go of, taken out or kept aside here may lie in the other drive by now, and be
    // private there.
    for key in [
        "released",
        "removed",
        "kept_aside",
        "local_edits",
        "rehashed",
        "conflict_copies",
    ] {
        let gone = json!({"drive": "another", key: ["diary.md", "open.md"]});
        let told = json!({"drive": "another", key: ["open.md"]});
        assert_eq!(without(gone), Some(told), "{key}");
    }
    // Nobody says of which drive the paths in a list of another kind are.
    let entries = json!({"drive": "another", "entries": ["diary.md"]});
    assert_eq!(
        without(entries),
        Some(json!({"drive": "another", "entries": []}))
    );
    assert_eq!(
        without(json!({"arrived": ["diary.md"]})),
        Some(json!({"arrived": []}))
    );
}

/// Why the saves here could not be sent is a sentence about any file: only its code is told.
#[test]
fn why_nothing_was_sent_is_told_by_its_code_and_hides_nothing_else() {
    let world = World::new();
    world.named("dshut", "shut.md", "root", "Words. #private\n", true);
    let shut = id("dshut");
    let answer = json!({
        "entries": ["a.md"],
        "flush_error": {"ok": false, "code": "storage",
            "error": format!("storage: 8 conflict copies of {shut} were refused")},
        "round_error": {"ok": false, "code": "left_out", "error": "shut.md is left out",
            "detail": {"path": "shut.md"}},
        // Only the top of an answer says what was sent.
        "node": {"flushed": "yes", "flush_error": "none"},
    });
    let told = world.door.without(SERVER, &world.source, answer);
    let expected = json!({
        "entries": ["a.md"],
        "flush_error": {"ok": false, "code": "storage"},
        "round_error": {"ok": false, "code": "left_out"},
        "node": {"flushed": "yes", "flush_error": "none"},
    });
    assert_eq!(told.expect("the rows are read"), Some(expected));
    // The jobs say a sentence for each domain.
    let jobs = json!({"flush_error": ["mine: offline", format!("mine: {shut} is refused")]});
    let told = world.door.without(SERVER, &world.source, jobs);
    let expected = json!({"flush_error": ["mine: offline"]});
    assert_eq!(told.expect("the rows are read"), Some(expected));
}

/// A node that was private once is known by the graph's ledger: a device without it cannot tell.
#[test]
fn a_preview_of_the_graph_needs_the_graphs_ledger_here() {
    let world = World::five();
    let event = id("evown");
    let row = json!({"target_event_id": event, "outcome": "ready", "reason": null,
        "detail": null, "expected": [], "plan": {"target_event_id": event,
            "target_delta_digest": "d", "target_graph_seq": "1", "retained": [],
            "ops": [{"entity_type": "node", "entity_id": id("nopen"), "operation": "update",
                "after_value": {"id": id("nopen"), "title": "Standup", "properties": {}}}]}});
    *world.tables.remote.lock().expect("remote") = vec![row.as_object().expect("a row").clone()];
    let ask = || {
        let asked = json!({"version": 1, "context_id": null, "event_id": event});
        let lesser = world.lesser();
        lesser.replica.remote_query("graph.preview_reversal", asked)
    };
    assert_eq!(ask().expect("all of it is here").len(), 1);
    world
        .tables
        .ungranted
        .lock()
        .expect("ungranted")
        .push("kg_events".to_owned());
    let answer = ask();
    assert!(is_unread(&answer), "{answer:?}");
}

/// What waited here to be sent may be private. Of a file whose row has not come back, or whose text
/// cannot be read, only how it went is told.
#[test]
fn what_was_just_sent_is_told_only_where_it_is_known_to_be_open() {
    let world = World::new();
    world.named("dopen", "open.md", "root", "Words.\n", true);
    world.named("dshut", "shut.md", "root", "Words. #private\n", true);
    world.named(
        "daway",
        "away.md",
        "root",
        "Words nobody read here.\n",
        false,
    );
    let sent = |entry: &str, text: &str| {
        json!({"entry_id": id(entry), "content_id": content_id(text.as_bytes()),
            "outcome": "sent", "size": text.len()})
    };
    world.folder("dfolder", "root", "Shut");
    world.named("dwithin", "within.md", "dfolder", "Words.\n", true);
    for (table, row) in shut("dfolder") {
        world.tables.put(&table, row);
    }
    world.folder("dtalk", "root", "Talk");
    world.named(
        "dsaid",
        "manifest.json",
        "dtalk",
        r#"{"title":"away"}"#,
        false,
    );
    world.named("dheard", "transcript.md", "dtalk", "Words heard.\n", false);
    world.named("dboard", "board.png", "dtalk", "sound", true);
    world.named("dboth", "both.md", "root", "Words of one.\n", false);
    world.named(
        "dcopy",
        "both.copy.md",
        "root",
        "Words of the other.\n",
        false,
    );
    let mut copy = sent("dcopy", "Words of the other.\n");
    copy["outcome"] = json!("conflict_copy");
    copy["conflict"] = json!({"of": id("dboth"), "entry_id": id("dcopy"), "name": "both.copy.md"});
    let open = sent("dopen", "Words.\n");
    let read_now = sent("daway", "Words nobody read here.\n");
    let answer = json!({"flushed": [
        open,
        sent("dshut", "Words. #private\n"),
        read_now,
        // Under way, and nobody can tell yet: a silence later on would say what it was.
        sent("nobody", "Words nobody has either.\n"),
        sent("nobody", "Words. #private\n"),
        // The text is open and lies in a private folder.
        {"entry_id": id("dwithin"), "content_id": content_id(b"Words.\n"), "size": 7,
            "outcome": "accepted"},
        // Its folder is a recording nobody has read yet.
        {"entry_id": id("dboard"), "content_id": content_id(b"sound"), "size": 5,
            "outcome": "accepted"},
        // Which file it is a copy of is read for it as well.
        copy,
        // A save that is lost is said, and not which one it was.
        {"entry_id": id("nobody"), "content_id": content_id(b"a"), "size": 1,
            "outcome": "dropped", "dropped": "source_gone"},
    ], "drive": "notes"});
    let told = world.door.without(SERVER, &world.source, answer);
    let lost = json!({"outcome": "dropped", "dropped": "source_gone"});
    let untold = json!({"outcome": "accepted"});
    let expected = json!({"flushed": [open, read_now, untold, copy, lost], "drive": "notes"});
    assert_eq!(told.expect("the rows are read"), Some(expected));

    // One that cannot be read now: how it went is told, and not of which file.
    let gone = content_id(b"Words nobody has.\n");
    world.named("dgone", "gone.md", "root", "Words nobody has.\n", false);
    world.shelf.there.lock().expect("there").remove(&gone);
    let mut away = sent("dgone", "Words nobody has.\n");
    away["outcome"] = json!("accepted");
    let away = json!({"flushed": [away, sent("dgone", "Words nobody has.\n")]});
    let told = world.door.without(SERVER, &world.source, away);
    let expected = json!({"flushed": [{"outcome": "accepted"}]});
    assert_eq!(told.expect("the rows are read"), Some(expected));
}

#[test]
fn every_door_and_lesser_read_refuses_while_behind() {
    use std::sync::atomic::Ordering;
    let world = World::new();
    world.named("dopen", "open.md", "root", "Words.\n", true);
    let lesser = world.door.source(SERVER, &world.source);
    let is_behind = |err: ReplicaError| match err {
        ReplicaError::Remote {
            code,
            message,
            retryable,
        } => {
            assert_eq!(code, crate::BEHIND);
            assert!(retryable);
            assert_eq!(message, crate::BEHIND_SENTENCE);
        }
        other => panic!("expected still_fetching, got {other:?}"),
    };

    world.tables.is_behind.store(true, Ordering::SeqCst);

    is_behind(
        world
            .door
            .names(SERVER, &world.source, &json!({"path": "open.md"}), false)
            .expect_err("names"),
    );
    is_behind(
        world
            .door
            .without(SERVER, &world.source, json!({"ok": true}))
            .expect_err("without"),
    );
    is_behind(
        world
            .door
            .names_note(
                SERVER,
                &world.source,
                crate::NoteVault {
                    drive: "notes",
                    subfolder: "",
                    default_template: None,
                },
                &json!({"path": "open.md"}),
                false,
            )
            .expect_err("names_note"),
    );
    is_behind(
        world
            .door
            .without_notes(SERVER, &world.source, "notes", "", json!({"rows": []}))
            .expect_err("without_notes"),
    );
    is_behind(
        world
            .door
            .notes_left_out(SERVER, &world.source, "notes", "", &["open.md"])
            .expect_err("notes_left_out"),
    );
    is_behind(
        world
            .door
            .leaves_out_nothing(SERVER, &world.source)
            .expect_err("leaves_out_nothing"),
    );
    is_behind(
        world
            .door
            .unread_in(SERVER, &world.source, None)
            .expect_err("unread_in"),
    );
    is_behind(
        world
            .door
            .ensure_settled(SERVER, &world.source)
            .expect_err("ensure_settled"),
    );
    // Lesser blocks every read method, including non-graph SQL and empty remote queries.
    is_behind(
        lesser
            .replica
            .query("SELECT 1 AS one", &[])
            .expect_err("non-graph query"),
    );
    is_behind(
        lesser
            .replica
            .remote_query("files.history", json!({"version": 1}))
            .expect_err("empty remote_query"),
    );
    is_behind(
        lesser
            .replica
            .fetch_blob("sha256:00")
            .expect_err("fetch_blob"),
    );
    is_behind(
        lesser
            .replica
            .cached_blob("sha256:00")
            .expect_err("cached_blob"),
    );
    is_behind(lesser.replica.presence("dir:alpha").expect_err("presence"));
    is_behind(
        lesser
            .replica
            .refused_commits("config_values")
            .expect_err("refused_commits"),
    );
    is_behind(
        lesser
            .replica
            .lets_out(&json!({"ok": true}))
            .expect_err("lets_out must refuse with BEHIND while behind"),
    );

    // Once settled again, reads resume immediately.
    world.tables.is_behind.store(false, Ordering::SeqCst);
    assert!(!world
        .door
        .names(SERVER, &world.source, &json!({"path": "open.md"}), false)
        .expect("names once settled"));
    assert!(lesser
        .replica
        .lets_out(&json!({"ok": true}))
        .expect("lets_out once settled"));
}

#[test]
fn zero_patience_does_not_bypass_startup_asking_and_without_notes_drops_private_tags() {
    let world = World::new();
    world.tables.is_asking.store(true, Ordering::SeqCst);
    assert!(
        world
            .door
            .left_out(SERVER, &world.source, Duration::ZERO)
            .expect("zero probe")
            .is_none(),
        "Duration::ZERO probe must not bypass startup asking == true"
    );
    assert!(
        world
            .door
            .left_out(SERVER, &world.source, Duration::from_millis(25))
            .expect("bounded wait")
            .is_some(),
        "non-zero patience falls back when !behind and server did not answer"
    );
    world.tables.is_asking.store(false, Ordering::SeqCst);

    let tags = json!({
        "vault": "v1",
        "tags": [
            {"path": "work", "count": 3},
            {"path": "private", "count": 2},
            {"path": "private/journal", "count": 1}
        ]
    });
    let filtered = world
        .door
        .without_notes(SERVER, &world.source, "notes", "", tags)
        .expect("without_notes")
        .expect("filtered tags");
    assert_eq!(
        filtered["tags"],
        json!([{"path": "work", "count": 3}]),
        "private tag entries must be stripped from notes.tags answers: {filtered}"
    );
}

#[test]
fn left_out_zero_patience_and_bounded_waits_stop_when_budget_expires() {
    use keeper_ports::{
        Arrears, BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica,
        ReplicaState, RowOp, RowWrites, Unit, UploadRefusal, WindowBase, WindowState,
    };
    use serde_json::Map;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    struct MovingReplica {
        inner: Arc<dyn Replica>,
        turn: AtomicU64,
        /// How many consecutive `query_at` calls bump `turn` mid-read
        /// (simulating concurrent live writes landing during `current_raw`).
        bump_for: AtomicUsize,
        rebuilds: AtomicUsize,
        delay: Duration,
    }

    impl Replica for MovingReplica {
        fn query(
            &self,
            sql: &str,
            params: &[Value],
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            self.inner.query(sql, params)
        }
        fn query_at(
            &self,
            sql: &str,
            params: &[Value],
        ) -> Result<(Vec<Map<String, Value>>, Option<String>), ReplicaError> {
            let (rows, revision) = self.inner.query_at(sql, params)?;
            // A list of an earlier turn is not taken for one of this.
            let turn = self.turn.load(Ordering::SeqCst);
            let revision = revision.map(|revision| format!("{revision} {turn}"));
            if sql.contains("json_group_array") {
                self.rebuilds.fetch_add(1, Ordering::SeqCst);
                if !self.delay.is_zero() {
                    std::thread::sleep(self.delay);
                }
                let prev = self.bump_for.load(Ordering::SeqCst);
                if prev > 0 {
                    self.bump_for.fetch_sub(1, Ordering::SeqCst);
                    self.turn.fetch_add(1, Ordering::SeqCst);
                }
            }
            Ok((rows, revision))
        }
        fn query_covered(
            &self,
            sql: &str,
            params: &[Value],
            base: &WindowBase,
            units: &[String],
        ) -> Result<Covered, ReplicaError> {
            self.inner.query_covered(sql, params, base, units)
        }
        fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
            self.inner.mutate(ops)
        }
        fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
            self.inner.subscribe(unit)
        }
        fn unsubscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
            self.inner.unsubscribe(unit)
        }
        fn set_window(&self, base: &WindowBase, values: &[String]) -> Result<(), ReplicaError> {
            self.inner.set_window(base, values)
        }
        fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
            self.inner.window_state(base)
        }
        fn set_presence(&self, scope: &str, value: Option<Value>) -> Result<(), ReplicaError> {
            self.inner.set_presence(scope, value)
        }
        fn presence(&self, scope: &str) -> Result<Vec<Peer>, ReplicaError> {
            self.inner.presence(scope)
        }
        fn commit_with_blobs(
            &self,
            blobs: Vec<BlobBody>,
            ops: Vec<RowOp>,
        ) -> Result<String, ReplicaError> {
            self.inner.commit_with_blobs(blobs, ops)
        }
        fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.fetch_blob(blob)
        }
        fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.cached_blob(blob)
        }
        fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
            self.inner.delivery(commit_id)
        }
        fn row_writes(
            &self,
            table: &str,
            row_id: &str,
            field: Option<&str>,
        ) -> Result<RowWrites, ReplicaError> {
            self.inner.row_writes(table, row_id, field)
        }
        fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
            self.inner.refused_commits(table)
        }
        fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
            self.inner.granted(table, variable)
        }
        fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
            self.inner.revoked_units(base)
        }
        fn upload_refusals(&self) -> Vec<UploadRefusal> {
            self.inner.upload_refusals()
        }
        fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
            self.inner.blob_cache_bytes()
        }
        fn mutate_superseding(
            &self,
            ops: Vec<RowOp>,
            earlier: Vec<String>,
        ) -> Result<String, ReplicaError> {
            self.inner.mutate_superseding(ops, earlier)
        }
        fn remote_query(
            &self,
            descriptor: &str,
            params: Value,
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            self.inner.remote_query(descriptor, params)
        }
        fn remote_command(
            &self,
            operation_id: &str,
            request_id: &str,
            params: Value,
        ) -> Result<CommandResult, ReplicaError> {
            self.inner.remote_command(operation_id, request_id, params)
        }
        fn sync_now(&self) {
            self.inner.sync_now();
        }
        fn state(&self) -> ReplicaState {
            self.inner.state()
        }
        fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
            self.inner.watch()
        }
        fn close(&self) {
            self.inner.close();
        }
        fn join(&self) -> bool {
            self.inner.join()
        }
        fn arrears(&self) -> Arrears {
            Arrears {
                behind: false,
                asking: false,
                turn: self.turn.load(Ordering::SeqCst),
            }
        }
    }

    // 1. `Duration::ZERO` probe must stop after 1 `Hidden` rebuild instead of
    //    retrying `AGAIN` (5) times when `arrears.turn` keeps moving.
    let world = World::new();
    world.named("dopen", "open.md", "root", "Words.\n", true);
    let moving = Arc::new(MovingReplica {
        inner: Arc::clone(&world.source.replica),
        turn: AtomicU64::new(1),
        bump_for: AtomicUsize::new(100),
        rebuilds: AtomicUsize::new(0),
        delay: Duration::ZERO,
    });
    let source = Source {
        replica: Arc::clone(&moving) as _,
        ..world.source.clone()
    };
    assert!(
        world
            .door
            .left_out(SERVER, &source, Duration::ZERO)
            .expect("zero probe")
            .is_none(),
        "moving turn must return None on zero-patience probe"
    );
    assert_eq!(
        moving.rebuilds.load(Ordering::SeqCst),
        1,
        "Duration::ZERO probe must run at most one Hidden rebuild, not AGAIN (5)"
    );

    // 2. Bounded patience stops once `until` elapses rather than running 5
    //    slow rebuilds past the budget.
    let moving_slow = Arc::new(MovingReplica {
        inner: Arc::clone(&world.source.replica),
        turn: AtomicU64::new(1),
        bump_for: AtomicUsize::new(100),
        rebuilds: AtomicUsize::new(0),
        delay: Duration::from_millis(35),
    });
    let slow_source = Source {
        replica: Arc::clone(&moving_slow) as _,
        ..world.source.clone()
    };
    let door_slow = Door::new(None, Arc::clone(&world.shelf) as _);
    assert!(door_slow
        .left_out(SERVER, &slow_source, Duration::from_millis(25))
        .expect("bounded probe")
        .is_none());
    assert_eq!(
        moving_slow.rebuilds.load(Ordering::SeqCst),
        1,
        "expired patience budget must stop immediately after current attempt"
    );

    // 3. When writes settle within patience (1 bump then steady), `left_out`
    //    retries once and succeeds.
    let moving_once = Arc::new(MovingReplica {
        inner: Arc::clone(&world.source.replica),
        turn: AtomicU64::new(1),
        bump_for: AtomicUsize::new(1),
        rebuilds: AtomicUsize::new(0),
        delay: Duration::ZERO,
    });
    let once_source = Source {
        replica: Arc::clone(&moving_once) as _,
        ..world.source.clone()
    };
    let door_once = Door::new(None, Arc::clone(&world.shelf) as _);
    assert!(
        door_once
            .left_out(SERVER, &once_source, Duration::from_secs(20))
            .expect("recovers")
            .is_some(),
        "transient turn bump within patience must retry and succeed"
    );

    // 4. Where it never settles, the fifth rebuild is the last, however much
    //    time is left.
    let moving_on = Arc::new(MovingReplica {
        inner: Arc::clone(&world.source.replica),
        turn: AtomicU64::new(1),
        bump_for: AtomicUsize::new(100),
        rebuilds: AtomicUsize::new(0),
        delay: Duration::ZERO,
    });
    let source_on = Source {
        replica: Arc::clone(&moving_on) as _,
        ..world.source.clone()
    };
    let door_on = Door::new(None, Arc::clone(&world.shelf) as _);
    assert!(door_on
        .left_out(SERVER, &source_on, Duration::from_secs(20))
        .expect("ample patience")
        .is_none());
    assert_eq!(moving_on.rebuilds.load(Ordering::SeqCst), 5);
}
