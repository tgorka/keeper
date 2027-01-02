//! One press over the texts of a whole folder (graph-modules E02 S3), against a
//! server that judges by the contract (`keeper_testkit::graph`) and through the
//! real dispatcher. The drive is fictional: a module `Wiki` with the directory
//! `Study` and its deeper folder `Courses`, and a second directory, `Travel`.

use std::sync::Arc;

use keeper_graph_api::{ProposedLevel, ProposedTextVm, ProposedTextsVm, TextFate, TextPickVm};
use keeper_ports::{Replica, Source};
use keeper_replica::SyncularReplica;
use keeper_runtime::LocalDispatcher;
use keeper_runtime_api::{DomainRef, ErrorCode, Listener, OpError, WirePolicy, WriteMode};
use keeper_testkit::graph::GraphServer;
use serde_json::{json, Value};
use tempfile::{tempdir, TempDir};

use super::*;
use crate::module::{DomainBinding, GraphConfig, GraphModule};
use crate::protocol::file_ref::PROFILE_VERSION;
use crate::protocol::generated::{MODEL_NAME, SOURCE_NAME};
use crate::protocol::proposal::{self, Proposal};
use crate::river_tests::{id, open, upsert, Seed, DB, SERVER};
use crate::wire_host::HeldDomain;

const ROOT: u32 = 1;
const WIKI: u32 = 2;
const STUDY: u32 = 3;
const COURSES: u32 = 4;
const TRAVEL: u32 = 5;
const LOOSE: u32 = 6;
const COURSE: u32 = 10;
const PACKING: u32 = 11;
/// The pages that lie in `Study` itself.
const PAGES: std::ops::Range<u32> = 20..37;

struct World {
    _dir: TempDir,
    replica: Arc<SyncularReplica>,
    server: Arc<GraphServer>,
    host: GraphWireHost,
    d: LocalDispatcher,
    texts: ProposedTexts,
}

fn world() -> World {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    let mut s = Seed::new();
    s.node(ROOT, "Collection", "drive", json!({PROFILE_VERSION: 5}));
    let module = json!({"keeper:module": "wiki"});
    s.member(ROOT, WIKI, "Collection", "Wiki", module, None);
    s.member(WIKI, STUDY, "Collection", "Study", json!({}), None);
    s.member(STUDY, COURSES, "Collection", "Courses", json!({}), None);
    s.member(WIKI, TRAVEL, "Collection", "Travel", json!({}), None);
    s.member(WIKI, LOOSE, "Resource", "Loose", json!({}), None);
    s.member(COURSES, COURSE, "Resource", "Course", json!({}), None);
    s.member(TRAVEL, PACKING, "Resource", "Packing", json!({}), None);
    for page in PAGES {
        let title = format!("Page {page}");
        s.member(STUDY, page, "Resource", &title, json!({}), None);
    }
    replica.mutate(s.ops).expect("seeded");
    let inner = Arc::clone(&replica) as Arc<dyn Replica>;
    let server = GraphServer::new(inner, DB, "ana", "dev1");
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::clone(&server) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let module = GraphModule::new(
        GraphConfig {
            state: dir.path().to_path_buf(),
            worker: None,
            macos_evidence: false,
            worker_sha256: None,
            ledger: None,
        },
        vec![DomainBinding {
            server: SERVER.to_owned(),
            database: DB.to_owned(),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
            source: Ok(source.clone()),
        }],
    );
    let info = keeper_runtime::AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (_, d) = keeper_runtime::Runtime::build(info, vec![Arc::new(module)]).expect("starts");
    let policy = || WirePolicy {
        listener: Listener::App,
        domains: Vec::new(),
        group_domains: Vec::new(),
        writes: WriteMode::Refuse,
        surfaces: false,
        web: false,
    };
    let held = HeldDomain {
        domain: here(),
        source,
    };
    let host = GraphWireHost::new(
        policy,
        vec![held],
        |_| Ok(()),
        dir.path().to_path_buf(),
        Arc::new(|| 1),
    );
    World {
        _dir: dir,
        replica,
        server,
        host,
        d,
        texts: ProposedTexts::default(),
    }
}

fn here() -> DomainRef {
    DomainRef::new(SERVER, DB)
}

/// The first texts of node `n`, as `okf.describe` files them: an empty overview
/// where it writes none.
fn first(n: u32, sentence: &str, overview: &str) -> Value {
    let content = id(5_000 + n);
    json!({"ops": [
        {"op": "create_content", "id": content, "owner_node_id": id(n),
         "body": {"inline_text": overview}},
        {"op": "update_node", "id": id(n), "expected_revision": "1",
         "set": {"description": sentence, "description_source": content},
         "set_properties": provenance(&content, "1")},
    ]})
}

fn provenance(content: &str, revision: &str) -> Value {
    json!({
        SUMMARY: {"$ref": {"entity_type": "content", "id": content, "revision": revision}},
        GENERATOR_NAME: GENERATOR, MODEL_NAME: "a-model", "okf:prompt": "okf.describe/2",
        SOURCE_NAME: {"entry_id": id(1), "revision": "1"}, "okf:plan": "job/1",
    })
}

/// `change` with its `update_node` as `with` leaves it.
fn but(mut change: Value, with: impl FnOnce(&mut Value)) -> Value {
    let ops = change["ops"].as_array_mut().expect("operations");
    with(ops.last_mut().expect("an update"));
    change
}

fn picks(texts: &[ProposedTextVm]) -> Vec<TextPickVm> {
    let of = |text: &ProposedTextVm| TextPickVm {
        proposal_id: text.proposal_id.clone(),
        revision: text.revision.clone(),
        digest: text.digest.clone(),
    };
    texts.iter().map(of).collect()
}

impl World {
    /// One text for each page of `Study`, for `Courses` and its page, and for
    /// `Study`: twenty. The folder's comes first, as if its members' came late.
    fn twenty(&self) {
        self.server
            .propose(&first(STUDY, "What I study.", "Pages and courses."));
        self.server.propose(&first(COURSES, "Two courses.", ""));
        self.server.propose(&first(COURSE, "A course.", ""));
        for page in PAGES {
            self.server
                .propose(&first(page, &format!("Page {page} says this."), ""));
        }
    }

    fn folders(&self) -> ProposedFoldersVm {
        self.texts.folders(&self.host)
    }

    fn read(&self, folder: u32) -> ProposedTextsVm {
        let read = self.texts.texts(&self.host, &here(), &id(folder));
        read.expect("read")
    }

    async fn decide(
        &self,
        folder: &ProposedTextsVm,
        picks: &[TextPickVm],
        approve: bool,
    ) -> Vec<TextDecidedVm> {
        let send = |input| {
            let d = self.d.clone();
            async move { d.call("graph.decide", input).await }
        };
        decide(folder, picks, approve, send, |_| {}).await
    }

    async fn undo(&self, one: &TextDecidedVm) -> TextDecidedVm {
        let event = one.event_id.as_deref().expect("it landed");
        let send = |input| {
            let d = self.d.clone();
            async move { d.call("graph.reverse", input).await }
        };
        undo(&here(), &one.proposal_id, event, send).await
    }

    fn description(&self, n: u32) -> Option<String> {
        let rows = self
            .replica
            .query(
                "SELECT description FROM kg_nodes WHERE id = ?1",
                &[json!(id(n))],
            )
            .expect("read");
        rows[0]["description"].as_str().map(str::to_owned)
    }

    /// Somebody else writes on node `n`.
    fn written(&self, n: u32) {
        let bump = "SELECT * FROM kg_nodes WHERE id = ?1";
        let mut row = self.replica.query(bump, &[json!(id(n))]).expect("read")[0].clone();
        row.insert("description".into(), json!("My own words."));
        row.insert("revision".into(), json!("2"));
        let write = upsert("kg_nodes", Value::Object(row));
        self.replica.mutate(vec![write]).expect("written");
    }
}

fn fates(decided: &[TextDecidedVm], fate: TextFate) -> usize {
    decided.iter().filter(|one| one.fate == fate).count()
}

/// The story's `verify`: twenty of one directory, one press, twenty events, and
/// each is taken back by itself.
#[tokio::test(flavor = "current_thread")]
async fn one_press_lands_twenty_texts_and_each_is_undone_by_itself() {
    let w = world();
    w.twenty();
    let all = w.folders();
    let [folder] = &all.folders[..] else {
        panic!("{all:?}");
    };
    assert_eq!((folder.title.as_str(), folder.count), ("Study", 20));
    assert_eq!((all.elsewhere, all.unread.len()), (0, 0));

    let study = w.read(STUDY);
    let decided = w.decide(&study, &picks(&study.texts), true).await;
    assert_eq!(fates(&decided, TextFate::Approved), 20, "{decided:?}");
    let events: HashSet<&str> = decided
        .iter()
        .filter_map(|one| one.event_id.as_deref())
        .collect();
    assert_eq!((events.len(), w.server.events().len()), (20, 20));
    assert_eq!(w.description(STUDY).as_deref(), Some("What I study."));
    assert_eq!(w.description(20).as_deref(), Some("Page 20 says this."));
    let marked = "SELECT id FROM kg_contents WHERE generated_by = 'okf.describe'";
    assert_eq!(w.replica.query(marked, &[]).expect("read").len(), 20);
    assert!(w.folders().folders.is_empty(), "nothing waits any more");

    // One of them is taken back, and the others stand.
    let taken = w.undo(&decided[3]).await;
    assert_eq!((taken.fate, taken.sentence), (TextFate::Undone, None));
    let standing = "SELECT id FROM kg_nodes WHERE description IS NOT NULL";
    assert_eq!(w.replica.query(standing, &[]).expect("read").len(), 19);
    // Then each of the others.
    for one in decided.iter().filter(|one| **one != decided[3]) {
        assert_eq!(w.undo(one).await.fate, TextFate::Undone, "{one:?}");
    }
    assert!(w.replica.query(standing, &[]).expect("read").is_empty());
    // Twice is refused, and it says so.
    let again = w.undo(&decided[3]).await;
    assert_eq!(again.sentence.as_deref(), Some(NOT_UNDONE));
}

/// A folder's text was made from its members' sentences: they land first, however
/// the proposals came and however the picks are sent.
#[tokio::test(flavor = "current_thread")]
async fn what_a_folder_holds_lands_before_the_folder() {
    let w = world();
    w.twenty();
    let study = w.read(STUDY);
    let at = |title: &str| study.texts.iter().position(|text| text.title == title);
    assert!(at("Course") < at("Courses") && at("Courses") < at("Study"));
    assert_eq!(study.texts[19].title, "Study");
    let mut sent = picks(&study.texts);
    sent.reverse();
    w.decide(&study, &sent, true).await;
    let order: Vec<String> = w.server.decisions().into_iter().map(|(id, _)| id).collect();
    let read: Vec<String> = study.texts.iter().map(|t| t.proposal_id.clone()).collect();
    assert_eq!(order, read);
    // Whose sentences a folder's text was made from.
    let courses = &study.texts[at("Courses").expect("there")];
    let course = &study.texts[at("Course").expect("there")];
    let [member] = &courses.made_from[..] else {
        panic!("{courses:?}");
    };
    assert_eq!(member.proposal_id, course.proposal_id);
    assert_eq!(study.texts[19].made_from.len(), 18, "not what lies deeper");
    assert_eq!(
        (course.path.clone(), course.folder),
        (vec!["Courses".to_owned()], false)
    );
}

/// A member that another folder holds too is read under one of them, and lands
/// before both.
#[test]
fn a_member_of_two_folders_lands_before_both() {
    let ids: Vec<String> = ["deep", "a", "shared", "b"].map(str::to_owned).to_vec();
    let within = HashMap::from([
        ("a".to_owned(), vec!["deep".to_owned(), "shared".to_owned()]),
        ("b".to_owned(), vec!["shared".to_owned()]),
    ]);
    let order: Vec<&str> = members_first(&ids, &within)
        .into_iter()
        .map(|at| ids[at].as_str())
        .collect();
    assert_eq!(order, ["deep", "shared", "a", "b"]);
}

/// What the reviewer reads: the new words beside those they replace, whose those
/// were, and that a text comes from a conversation.
#[test]
fn the_new_words_stand_beside_those_they_replace() {
    let w = world();
    let content = id(5_000 + STUDY);
    let mut s = Seed::new();
    let made = json!({SUMMARY: provenance(&content, "4")[SUMMARY], GENERATOR_NAME: GENERATOR});
    s.node(STUDY, "Collection", "Study", made);
    s.node(LOOSE, "Resource", "Loose", json!({}));
    let mut rows: Vec<Value> = Vec::new();
    for op in s.ops {
        let keeper_ports::RowOp::Upsert { values, .. } = op else {
            continue;
        };
        rows.push(Value::Object(values));
    }
    rows[0]["description"] = json!("What I studied.");
    rows[0]["description_source_id"] = json!(content);
    rows[1]["description"] = json!("My own words.");
    let write = |row: Value| upsert("kg_nodes", row);
    w.replica
        .mutate(rows.into_iter().map(write).collect())
        .expect("written");
    let overview = upsert(
        "kg_contents",
        json!({"graph": DB, "author_actor": "server", "author_client": "server",
               "id": content, "owner_node_id": id(STUDY), "revision": "4",
               "body": json!({"inline_text": "An old overview."}).to_string(),
               "generated_by": GENERATOR, "created_event_id": "e", "updated_event_id": "e"}),
    );
    w.replica.mutate(vec![overview]).expect("written");

    // The overview is taken away, and the sentence is another.
    let mut again = provenance(&content, "5");
    again[SOURCE_KIND] = json!("conversation");
    w.server.propose(&json!({"ops": [
        {"op": "update_content", "id": content, "owner_node_id": id(STUDY),
         "expected_revision": "4", "body": {"inline_text": ""}},
        {"op": "update_node", "id": id(STUDY), "expected_revision": "1",
         "set": {"description": "What I study.", "description_source": content},
         "set_properties": again},
    ]}));
    w.server
        .propose(&but(first(LOOSE, "A page.", "Long."), |update| {
            update["set"]["title"] = json!("Loose ends");
            update["set_properties"][GENERATED_TITLE] = json!("Loose ends");
        }));

    let study = w.read(STUDY);
    let [text] = &study.texts[..] else {
        panic!("{study:?}");
    };
    assert!(text.conversation && text.folder && text.held.is_none());
    let row = |level, new: Option<&str>, old: Option<&str>, old_by_person| ProposedWordsVm {
        level,
        new: new.map(str::to_owned),
        old: old.map(str::to_owned),
        old_by_person,
    };
    assert_eq!(
        text.words,
        [
            row(
                ProposedLevel::Sentence,
                Some("What I study."),
                Some("What I studied."),
                false
            ),
            row(
                ProposedLevel::Overview,
                None,
                Some("An old overview."),
                false
            ),
        ]
    );
    // A page that lies in the module itself is read there.
    let wiki = w.read(WIKI);
    assert_eq!(wiki.texts.len(), 1);
    assert!(!wiki.texts[0].conversation);
    assert_eq!(
        wiki.texts[0].words,
        [
            row(
                ProposedLevel::Title,
                Some("Loose ends"),
                Some("Loose"),
                true
            ),
            row(
                ProposedLevel::Sentence,
                Some("A page."),
                Some("My own words."),
                true
            ),
            row(ProposedLevel::Overview, Some("Long."), None, false),
        ]
    );
}

/// Only what a reviewer reads here is one of these: whatever does anything beside
/// it is a proposal of another kind, which no press takes along.
#[tokio::test(flavor = "current_thread")]
async fn proposals_of_other_kinds_and_folders_are_not_taken_along() {
    let w = world();
    let page = first(20, "A page.", "");
    let content = id(5_020);
    let others = [
        // Another property, another node, another order, a time of its own, and
        // the marks of words that stay.
        but(page.clone(), |u| {
            u["remove_properties"] = json!([GENERATED_TITLE])
        }),
        json!({"ops": [{"op": "update_node", "id": id(20), "expected_revision": "1",
            "set": {"description": "A page.", "description_source": content},
            "remove_properties": [SOURCE_KIND], "set_properties": {GENERATOR_NAME: GENERATOR}}]}),
        json!({"ops": [page["ops"][0], {"op": "update_node", "id": id(20),
            "expected_revision": "1", "set": {"description_source": null},
            "set_properties": page["ops"][1]["set_properties"]}]}),
        json!({"ops": [{"op": "update_node", "id": id(20), "expected_revision": "1",
            "set": {"description": "A page."}, "remove_properties": [SUMMARY],
            "set_properties": {GENERATOR_NAME: GENERATOR}}]}),
        but(page.clone(), |u| u["set_properties"]["mine"] = json!(1)),
        but(page.clone(), |u| {
            u["remove_properties"] = json!(["okf:directory"])
        }),
        json!({"ops": [page["ops"][0], page["ops"][1],
            {"op": "archive_node", "id": id(21), "expected_revision": "1"}]}),
        json!({"ops": [page["ops"][1], page["ops"][0]]}),
        json!({"ops": page["ops"], "event_time_ms": 5}),
        // No model's text at all, and a model's that would read as a person's.
        json!({"ops": [{"op": "update_node", "id": id(20), "expected_revision": "1",
                        "set": {"description": "An edit."}}]}),
        but(page.clone(), |u| {
            u["set"] = json!({"description": "Unmarked."})
        }),
        but(page.clone(), |u| u["set"]["title"] = json!("Unmarked")),
        but(page.clone(), |u| {
            u["set_properties"][SUMMARY]["$ref"]["revision"] = json!("7");
        }),
        // Words that nobody would see here.
        json!({"ops": [
            {"op": "create_content", "id": content, "owner_node_id": id(20),
             "body": {"reference": {"resource_node_id": id(21), "observed_revision": null}}},
            page["ops"][1]]}),
    ];
    for (at, one) in others.iter().enumerate() {
        assert!(change::parse(one, normalise).is_ok(), "{at} is no change");
    }
    let known: Vec<String> = others.iter().map(|one| w.server.propose(one)).collect();
    let mine = w.server.propose(&first(21, "Another page.", ""));
    let travel = w.server.propose(&first(PACKING, "What to pack.", ""));

    let all = w.folders();
    let counts: Vec<(&str, u32)> = all
        .folders
        .iter()
        .map(|folder| (folder.title.as_str(), folder.count))
        .collect();
    assert_eq!(counts, [("Study", 1), ("Travel", 1)]);
    let study = w.read(STUDY);
    // A pick of another folder's, or of another kind, decides nothing.
    let mut sent = picks(&study.texts);
    sent.extend(picks(&w.read(TRAVEL).texts));
    sent.push(TextPickVm {
        proposal_id: known[0].clone(),
        ..sent[0].clone()
    });
    let decided = w.decide(&study, &sent, true).await;
    assert_eq!(fates(&decided, TextFate::Approved), 1);
    assert_eq!(fates(&decided, TextFate::Open), 2);
    assert_eq!(w.server.decisions(), [(mine, "approve".to_owned())]);
    for id in known.iter().chain([&travel]) {
        assert_eq!(w.server.status(id).as_deref(), Some("open"));
    }
}

/// What cannot land stays open with its reason, and the others land: changed
/// before the press, or refused by the server at it. So does what is unticked.
#[tokio::test(flavor = "current_thread")]
async fn what_cannot_land_stays_open_and_the_others_land() {
    let w = world();
    w.twenty();
    w.written(20);
    w.server.refuse(&id(21));
    let study = w.read(STUDY);
    let text = |title: &str| {
        let found = study.texts.iter().find(|text| text.title == title);
        found.expect("there").clone()
    };
    assert_eq!(text("Page 20").held.as_deref(), Some(HELD_MOVED));
    assert_eq!(
        text("Page 20").words[0].old.as_deref(),
        Some("My own words.")
    );
    let ticked: Vec<ProposedTextVm> = study
        .texts
        .iter()
        .filter(|text| text.title != "Page 22")
        .cloned()
        .collect();
    let decided = w.decide(&study, &picks(&ticked), true).await;
    assert_eq!(decided.len(), 19);
    assert_eq!(fates(&decided, TextFate::Approved), 17);
    let why = |title: &str| {
        let of = text(title).proposal_id;
        let one = decided.iter().find(|one| one.proposal_id == of);
        one.and_then(|one| one.sentence.clone())
    };
    assert_eq!(why("Page 20").as_deref(), Some(HELD_MOVED));
    assert_eq!(why("Page 21").as_deref(), Some(INADMISSIBLE));
    for title in ["Page 20", "Page 21", "Page 22"] {
        let status = w.server.status(&text(title).proposal_id);
        assert_eq!(status.as_deref(), Some("open"), "{title}");
    }
    assert_eq!(w.description(20).as_deref(), Some("My own words."));
    assert_eq!(w.description(STUDY).as_deref(), Some("What I study."));
    assert_eq!(w.folders().folders[0].count, 3);

    // Changed between the reading and the press: the server ends that one.
    let after = w.read(STUDY);
    w.written(22);
    let decided = w.decide(&after, &picks(&after.texts), true).await;
    let raced = decided
        .iter()
        .find(|one| one.proposal_id == text("Page 22").proposal_id);
    assert_eq!(raced.and_then(|one| one.sentence.as_deref()), Some(STALE));
    assert_eq!(w.description(22).as_deref(), Some("My own words."));
}

/// A text that would write over a person's note, or that names another content
/// than the overview that stands there, never lands: nobody reads there what goes.
#[tokio::test(flavor = "current_thread")]
async fn a_note_of_a_person_is_never_written_over() {
    let w = world();
    let note = id(9_000);
    let row = upsert(
        "kg_contents",
        json!({"graph": DB, "author_actor": "ana", "author_client": "dev1", "id": note,
               "owner_node_id": id(20), "revision": "1", "generated_by": null,
               "body": json!({"inline_text": "My note."}).to_string(),
               "created_event_id": "e", "updated_event_id": "e"}),
    );
    w.replica.mutate(vec![row]).expect("written");
    w.server.propose(&json!({"ops": [
        {"op": "update_content", "id": note, "owner_node_id": id(20), "expected_revision": "1",
         "body": {"inline_text": "A model's words."}},
        {"op": "update_node", "id": id(20), "expected_revision": "1",
         "set_properties": provenance(&note, "2")},
    ]}));
    w.server.propose(&json!({"ops": [
        {"op": "update_node", "id": id(20), "expected_revision": "1",
         "set": {"description": "Marked by a note.", "description_source": note},
         "set_properties": {GENERATOR_NAME: GENERATOR}},
    ]}));
    let study = w.read(STUDY);
    let held: Vec<Option<&str>> = study.texts.iter().map(|t| t.held.as_deref()).collect();
    assert_eq!(held, [Some(HELD_OLDER), Some(HELD_ELSEWHERE)]);
    let decided = w.decide(&study, &picks(&study.texts), true).await;
    assert_eq!(fates(&decided, TextFate::Open), 2);
    assert!(w.server.decisions().is_empty());
    // The older alone.
    w.decide(&study, &picks(&study.texts[1..]), false).await;
    let left = w.read(STUDY);
    assert_eq!(left.texts[0].held.as_deref(), Some(HELD_ELSEWHERE));
}

/// What this person, or a program of theirs, proposed is decided where it always
/// was: no job wrote it.
#[test]
fn a_look_alike_of_ones_own_is_none_of_these() {
    let w = world();
    let mine = w.server.propose(&first(20, "By a program.", ""));
    w.server.proposed_by(&mine, "ana");
    w.server.propose(&first(21, "By the job.", ""));
    assert_eq!(w.folders().folders[0].count, 1);
    assert_eq!(w.read(STUDY).texts[0].title, "Page 21");
}

/// A member that is read under another folder, and so does not land with this
/// one, is named: this folder's own text was written from its sentence too.
#[test]
fn a_member_read_under_another_folder_is_named() {
    let w = world();
    let mut s = Seed::new();
    // `Packing` lies in `Study` too, and is read there: by the title it is first.
    s.edge("contains", STUDY, PACKING, json!({}));
    w.replica.mutate(s.ops).expect("seeded");
    let packing = w.server.propose(&first(PACKING, "What to pack.", ""));
    w.server.propose(&first(TRAVEL, "Where I go.", ""));
    let travel = w.read(TRAVEL);
    assert_eq!(travel.texts.len(), 1);
    let named = &travel.texts[0].made_from;
    assert_eq!((named.len(), named[0].title.as_str()), (1, "Packing"));
    assert_eq!(named[0].proposal_id, packing);
}

/// What became of a text is asked by its proposal: landed, with its event, by a
/// decision that had no answer or was made elsewhere; or ended another way.
#[tokio::test(flavor = "current_thread")]
async fn what_became_of_a_text_is_learnt_afterwards() {
    let w = world();
    let lands = w.server.propose(&first(20, "A page.", ""));
    let refused = w.server.propose(&first(21, "A page.", ""));
    let raced = w.server.propose(&first(22, "A page.", ""));
    let waits = w.server.propose(&first(23, "A page.", ""));
    let study = w.read(STUDY);
    w.written(22);
    let of = |id: &str| -> Vec<ProposedTextVm> {
        let one = study.texts.iter().filter(|text| text.proposal_id == id);
        one.cloned().collect()
    };
    let approved = w.decide(&study, &picks(&of(&lands)), true).await;
    w.decide(&study, &picks(&of(&raced)), true).await;
    w.decide(&study, &picks(&of(&refused)), false).await;
    let ask = async |id: &str| {
        let input = json!({"target": {"server": SERVER, "domain": DB}, "proposal_id": id});
        fate_of(id, "1", &w.d.call("graph.proposal", input).await)
    };
    assert_eq!(ask(&lands).await.as_ref(), Some(&approved[0]));
    let fate = |one: Option<TextDecidedVm>| one.map(|one| (one.fate, one.sentence));
    assert_eq!(fate(ask(&refused).await), Some((TextFate::Refused, None)));
    let stale = Some((TextFate::Open, Some(STALE.to_owned())));
    assert_eq!(fate(ask(&raced).await), stale);
    assert_eq!(ask(&waits).await, None, "it still waits");
    let unread = OpError::new(ErrorCode::Unavailable, "unavailable", "offline");
    assert_eq!(fate_of(&lands, "1", &Err(unread)), None);
}

/// Why nothing was sent is said as it is: a server that was not reached, or a
/// drive this device may not ask about.
#[test]
fn why_nothing_was_sent_is_said_as_it_is() {
    let why = |code, detail| unsent(&OpError::new(code, "reason", detail));
    assert_eq!(why(ErrorCode::Unavailable, "x"), DECISION_UNREACHED);
    let locked = why(ErrorCode::Refused, "this drive is locked here.");
    assert_eq!(locked, "Nothing was applied: this drive is locked here.");
}

/// Refusing the whole folder is one act too, and takes what cannot land.
#[tokio::test(flavor = "current_thread")]
async fn a_whole_folder_is_refused_in_one_act() {
    let w = world();
    w.twenty();
    let travel = w.server.propose(&first(PACKING, "What to pack.", ""));
    w.written(20);
    let study = w.read(STUDY);
    let decided = w.decide(&study, &picks(&study.texts), false).await;
    assert_eq!(fates(&decided, TextFate::Refused), 20);
    assert!(w.server.events().is_empty(), "nothing was written");
    assert_eq!(w.server.status(&travel).as_deref(), Some("open"));
    let left = w.folders().folders;
    assert_eq!((left.len(), left[0].title.as_str()), (1, "Travel"));
}

/// A press decides what was read: another text in its place is not approved, nor
/// is one that was decided elsewhere meanwhile.
#[tokio::test(flavor = "current_thread")]
async fn only_what_was_read_is_decided() {
    let w = world();
    w.server.propose(&first(20, "A page.", ""));
    let study = w.read(STUDY);
    let mut other = picks(&study.texts);
    other[0].digest = "0".repeat(64);
    let decided = w.decide(&study, &other, true).await;
    assert_eq!(decided[0].sentence.as_deref(), Some(ANOTHER));
    assert!(w.server.decisions().is_empty());

    let read = picks(&study.texts);
    w.decide(&study, &read, false).await;
    let decided = w.decide(&w.read(STUDY), &read, true).await;
    assert_eq!(decided[0].sentence.as_deref(), Some(GONE));
}

/// The digest a decision sends names the revision that was read, also one that
/// took the place of an earlier.
#[test]
fn a_later_revision_has_its_own_digest() {
    let change = first(20, "A page.", "");
    let parsed = change::parse(&change, normalise).expect("a change");
    let mut row: ProposalRow = serde_json::from_value(json!({
        "id": format!("{}/3", id(1)), "proposal_id": id(1), "revision": "3", "status": "open",
        "reason": null, "digest": "", "change": change, "reviewers": ["ana"],
        "expires_at_ms": null, "proposer_actor": "tool", "created_at_ms": 1,
        "decided_at_ms": null, "decided_by": null, "decided_event_id": null,
    }))
    .expect("a row");
    for (revision, base) in [("3", Some("2")), ("1", None)] {
        let of = Proposal::new(
            id(1),
            base.map(str::to_owned),
            parsed.clone(),
            vec!["ana".to_owned()],
            None,
        );
        let digest = proposal::digest(DB, &of.expect("a proposal")).expect("a digest");
        revision.clone_into(&mut row.revision);
        let read = Describe::of(DB, &row).expect("a text");
        assert_eq!((read.digest, read.revision), (digest, revision.to_owned()));
    }
}

/// Of two texts for one node only the newer can land.
#[test]
fn an_older_text_waits_behind_a_newer_one() {
    let w = world();
    let old = w.server.propose(&first(20, "An older text.", ""));
    let content = id(6_000);
    w.server.propose(&json!({"ops": [
        {"op": "create_content", "id": content, "owner_node_id": id(20),
         "body": {"inline_text": ""}},
        {"op": "update_node", "id": id(20), "expected_revision": "1",
         "set": {"description": "A newer text.", "description_source": content},
         "set_properties": provenance(&content, "1")},
    ]}));
    let study = w.read(STUDY);
    let held: Vec<(bool, Option<&str>)> = study
        .texts
        .iter()
        .map(|text| (text.proposal_id == old, text.held.as_deref()))
        .collect();
    assert_eq!(held, [(true, Some(HELD_OLDER)), (false, None)]);
}

/// Once the server is out of reach nothing more is sent, and every text says so;
/// one without an answer may still land, and that is said too.
#[tokio::test(flavor = "current_thread")]
async fn once_the_server_is_out_of_reach_nothing_more_is_sent() {
    let w = world();
    w.twenty();
    let study = w.read(STUDY);
    let away = OpError::new(ErrorCode::Unavailable, "unavailable", "offline");
    let unheard = json!({"ok": true, "outcome": {"outcome": "pending", "cause": "transport",
                                                 "code": null}});
    for (answer, first, sentence) in [
        (Err(away), TextFate::Open, DECISION_UNREACHED),
        (Ok(unheard), TextFate::Sent, DECISION_PENDING),
    ] {
        let mut sent = 0;
        let mut heard = Vec::new();
        let send = |_| {
            sent += 1;
            std::future::ready(answer.clone())
        };
        let hear = |one: &TextDecidedVm| heard.push(one.clone());
        let decided = decide(&study, &picks(&study.texts), true, send, hear).await;
        assert_eq!((sent, decided.len()), (1, 20));
        assert_eq!(heard, decided, "each is said as it is known");
        assert_eq!(decided[0].fate, first);
        assert_eq!(decided[0].sentence.as_deref(), Some(sentence));
        for one in &decided[1..] {
            assert_eq!(one.fate, TextFate::Open);
            assert_eq!(one.sentence.as_deref(), Some(DECISION_UNREACHED));
        }
    }
}

/// A drive that was not read is no drive without texts.
#[test]
fn a_drive_out_of_reach_is_named() {
    let w = world();
    w.twenty();
    w.server.set_online(false);
    let all = w.folders();
    assert_eq!((all.folders.len(), all.unread), (0, vec![DB.to_owned()]));
    let refused = w.texts.texts(&w.host, &here(), &id(STUDY));
    assert_eq!(refused.expect_err("not read"), UNREACHED);
    w.server.set_online(true);
    assert_eq!(w.folders().folders[0].count, 20);
}

/// A change is read from the server once; the list each time, page after page.
/// What this device's map does not have is counted and not passed over.
#[test]
fn a_change_is_read_once_and_what_is_not_here_is_counted() {
    let w = world();
    w.twenty();
    for _ in 0..100 {
        w.server.propose(&first(PACKING, "What to pack.", ""));
    }
    assert_eq!(w.folders().folders[1].count, 100, "more than one page");
    assert_eq!(w.server.queries("graph.proposals"), 2);
    let w = world();
    w.twenty();
    w.server.propose(&first(999, "Not on this device.", ""));
    assert_eq!(w.folders().elsewhere, 1);
    assert_eq!(w.server.queries("graph.proposal"), 21);
    w.read(STUDY);
    assert_eq!(w.folders().folders[0].count, 20);
    assert_eq!(w.server.queries("graph.proposal"), 21);
    assert_eq!(w.server.queries("graph.proposals"), 3);
}

/// The catalogue has no operation that decides a whole folder, so no door offers
/// one: the four that decide are those it had, and none is reached from the wire.
/// The fifth of their class decides on no text: it writes a copy of a collection
/// into a folder of the person's (D-96).
#[test]
fn no_operation_of_the_catalogue_approves_a_folder() {
    let deciding: Vec<&str> = keeper_graph_api::OPERATIONS
        .iter()
        .filter(|spec| spec.effect == keeper_runtime_api::Effect::Decide)
        .map(|spec| spec.id)
        .collect();
    let known = [
        "graph.discard",
        "graph.decide",
        "graph.acknowledge",
        "graph.reverse",
        "graph.export",
    ];
    assert_eq!(deciding, known);
}

/// Repeated `folders()` polls reuse the cached folder grouping while neither
/// the waiting proposals nor `kg_*` tables change, and invalidate cleanly when
/// proposals or the graph move.
#[test]
fn folders_caches_unchanged_proposals_and_invalidates_on_change() {
    let w = world();
    // Empty waiting list returns immediately without touching SQLite.
    assert!(w.folders().folders.is_empty());

    w.twenty();
    let first_read = w.folders();
    assert_eq!(first_read.folders.len(), 1);
    assert_eq!(
        (
            first_read.folders[0].title.as_str(),
            first_read.folders[0].count
        ),
        ("Study", 20)
    );

    // Unchanged poll returns identical cached result.
    let second_read = w.folders();
    assert_eq!(second_read, first_read);

    // Adding a proposal in another folder invalidates the cache immediately.
    w.server.propose(&first(PACKING, "What to pack.", ""));
    let third_read = w.folders();
    assert_eq!(third_read.folders.len(), 2);
    assert_eq!(third_read.folders[1].title, "Travel");
    assert_eq!(third_read.folders[1].count, 1);

    // Renaming the folder in `kg_nodes` invalidates the cache immediately.
    let mut renamed = w
        .replica
        .query("SELECT * FROM kg_nodes WHERE id = ?1", &[json!(id(STUDY))])
        .expect("read study")[0]
        .clone();
    renamed.insert("title".to_owned(), json!("Research"));
    renamed.insert("revision".to_owned(), json!("2"));
    let rows_before = w.replica.state().rows;
    w.replica
        .mutate(vec![upsert("kg_nodes", Value::Object(renamed))])
        .expect("rename study");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while w.replica.state().rows == rows_before && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let fourth_read = w.folders();
    assert_eq!(fourth_read.folders[0].title, "Research");

    // A `files_entries` write advances `files_gen`, which also invalidates the folder cache
    // because `level::gathers_many` consults `files_entries` drive roots.
    let g_before = w.replica.graph_table_generations().expect("gens");
    let rows_before = w.replica.state().rows;
    w.replica
        .mutate(vec![upsert(
            "files_entries",
            json!({
                "id": id(777),
                "domain": DB,
                "drive_key": format!("{DB}/main"),
                "parent_id": id(777),
                "name": "root",
                "name_fold": "root",
                "kind": "dir",
                "content_id": null,
                "size": 0,
                "media_type": null,
                "mtime_ms": 1_700_000_000_000_i64,
                "mode": "0755",
                "revision": "1",
                "lifecycle": "live",
                "created_event_id": id(777),
                "updated_event_id": id(777),
                "updated_seq": "1",
                "author_actor": "ana",
                "author_client": "dev1",
            }),
        )])
        .expect("files_entries write");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while w.replica.state().rows == rows_before && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let g_after = w.replica.graph_table_generations().expect("gens after");
    assert_eq!(g_after.0, g_before.0, "kg_gen unchanged");
    assert!(g_after.1 > g_before.1, "files_gen advanced");
    let fifth_read = w.folders();
    assert_eq!(fifth_read.folders[0].title, "Research");
}
