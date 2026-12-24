//! A result handed in against the files server's own rules (D-80): one proposal that
//! makes a new file in `inbox/review`, what it answers for its record, and what it
//! refuses. What is tied to the file afterwards is the graph module's
//! (`keeper-graph`'s `hand_in_tests`), and both together are `keeper-cli`'s
//! `tests/mcp.rs`.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use keeper_accounts_api::Role;
use keeper_files_api::catalogue::{DecideInput, DomainTarget};
use keeper_files_api::rows::{ApprovalBasis, Entry, Lifecycle};
use keeper_link_api::node_link;
use keeper_ports::{Replica as _, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;

use super::*;
use crate::module::review::decide;
use crate::Layout;

const SERVER_URL: &str = "http://stand-in";
const DOMAIN: &str = "alpha";

/// A drive `notes` with an inbox, seen by its person's device.
struct World {
    _dir: tempfile::TempDir,
    _store: Arc<StandIn>,
    server: Arc<FilesServer>,
    replica: Arc<FilesReplica>,
    files: Files,
    review: String,
    /// The nodes of the drive's folder `A` and of a note in it.
    place: String,
    note: String,
}

impl World {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let holds = Arc::clone(&store);
        server.set_objects(move |content| holds.prepare_naming(content));
        server.set_role("ana", Role::Owner);
        // The first by name has no inbox.
        server.create_drive("ana", "archive");
        let root = server.create_drive("ana", "notes");
        let folder = server.mkdir("ana", &root, "A");
        let inbox = server.mkdir("ana", &root, "inbox");
        let review = server.mkdir("ana", &inbox, "review");
        let text = store.seed(b"A plan.\n");
        let plan = server.create_file("ana", &folder, "plan.md", &text, 8);
        let place = server.bind_node(&folder, "Collection", "A");
        let note = server.bind_node(&plan, "Resource", "Plan");
        let name = server.bind_node("no-entry", "Vocabulary", TARGET);
        server.set_node_properties(
            &name,
            json!({"$definition": {"defines": TARGET, "status": "active"}}),
        );

        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Owner);
        for unit in crate::units(DOMAIN, "ana", "ana.1") {
            replica.subscribe(unit).expect("a unit");
        }
        replica.pull();
        let dir = tempfile::tempdir().expect("state");
        let slot = StoreSlot::default();
        let wait = Duration::from_secs(5);
        slot.set(
            announced_store(&store.server_url(), DOMAIN, store.token(), wait).expect("a store"),
        );
        let grants =
            Arc::new(HttpGrants::new(&store.base_url(), store.token(), wait).expect("the grants"));
        let config = TransferConfig::contract(dir.path().join("plans"));
        let transfer = Arc::new(
            StoreTransfer::new(grants, &store.base_url(), slot, config).expect("the transfer"),
        );
        let files = Files::new(
            SERVER_URL,
            replica.source(DOMAIN),
            Some(transfer),
            &Layout::under(dir.path()),
        )
        .expect("the files")
        .with_receipt_wait(Duration::from_millis(500));
        files.subscribe_drives().expect("the drives");
        replica.pull();
        Self {
            _dir: dir,
            _store: store,
            server,
            replica,
            files,
            review,
            place,
            note,
        }
    }

    fn hand_in(&self, name: &str, more: Value) -> Result<Value, OpError> {
        let mut input = json!({
            "target": {"server": SERVER_URL, "domain": DOMAIN}, "name": name,
            "content": base64::engine::general_purpose::STANDARD.encode(b"Found.\n"),
            "reviewers": ["ana"],
        });
        for (key, value) in more.as_object().expect("fields") {
            input[key] = value.clone();
        }
        let answer = hand_in(
            &self.files,
            &serde_json::from_value(input).expect("an input"),
        );
        self.replica.pull();
        answer
    }

    fn decide(&self, handed: &Value, approve: bool) {
        let of = |key: &str| handed[key].as_str().expect("text").to_owned();
        let input = DecideInput {
            target: DomainTarget {
                server: SERVER_URL.to_owned(),
                domain: DOMAIN.to_owned(),
            },
            ids: vec![format!("{}/{}", of("proposal_id"), of("proposal_revision"))],
            change_set: None,
            approve,
            reject: !approve,
        };
        decide(&self.files, &input).expect("decided");
        self.replica.pull();
    }

    fn in_review(&self) -> Vec<Entry> {
        let mut found = self.server.entries();
        found.retain(|entry| entry.parent_id == self.review && entry.lifecycle == Lifecycle::Live);
        found.sort_by(|a, b| a.name.cmp(&b.name));
        found
    }
}

/// E04-REQ-17, E04-REQ-18: one proposal, and nothing in the drive before the person's
/// word. Approved it is the file in review, as the proposer's text; rejected it is none.
#[test]
fn a_result_is_one_proposal_until_its_person_decides() {
    let w = World::new();
    let link = |node: &str| node_link(DOMAIN, node);
    let more = json!({"place": link(&w.place), "sources": [link(&w.note), link(&w.note)]});
    let head = w.server.head();
    let handed = w.hand_in("report.md", more.clone()).expect("handed in");
    assert_eq!(handed["outcome"], "proposed", "{handed}");
    assert_eq!(
        (&handed["drive"], &handed["path"]),
        (&json!("notes"), &json!("inbox/review/report.md"))
    );
    assert_eq!(
        (&handed["name"], &handed["renamed"]),
        (&json!("report.md"), &json!(false))
    );
    assert_eq!(w.server.proposals().len(), 1);
    assert_eq!(w.server.head(), head, "the drive stands where it stood");
    assert!(w.in_review().is_empty());

    w.decide(&handed, true);
    let [file] = &w.in_review()[..] else {
        panic!("one file");
    };
    assert_eq!(file.name, "report.md");
    // What the record keeps is what the file and the nodes are called.
    assert_eq!(
        handed["hand_in"],
        json!({"entry_id": file.id, "place": w.place, "sources": [w.note]})
    );
    let events = w.server.events();
    let (event, _) = events
        .iter()
        .find(|(event, _)| event.id == file.created_event_id)
        .expect("its event");
    // So it is the proposer's text by D-59, whoever approved it.
    let basis = &event.approval_basis;
    assert!(matches!(basis, ApprovalBasis::Proposal { .. }), "{basis:?}");

    let handed = w.hand_in("second.md", more).expect("handed in");
    w.decide(&handed, false);
    assert_eq!(w.in_review().len(), 1, "a rejection leaves nothing");
}

/// E04-REQ-17: it never replaces a file, by whatever case its name is asked for, nor
/// takes the name another open hand-in will give; the answer says which name it is.
#[test]
fn a_name_that_is_taken_is_numbered() {
    let w = World::new();
    let name = |asked: &str| {
        let handed = w.hand_in(asked, json!({})).expect("handed in");
        assert_eq!(handed["renamed"], json!(handed["name"] != asked));
        assert_eq!(
            handed["path"],
            json!(format!(
                "inbox/review/{}",
                handed["name"].as_str().expect("a name")
            ))
        );
        (handed["name"].as_str().expect("a name").to_owned(), handed)
    };
    let (first, handed) = name("report.md");
    assert_eq!(first, "report.md");
    assert_eq!(name("report.md").0, "report (2).md", "the first is open");
    w.decide(&handed, true);
    let (third, handed) = name("Report.MD");
    assert_eq!(third, "Report (3).MD");
    w.decide(&handed, true);
    let names: Vec<String> = w.in_review().into_iter().map(|entry| entry.name).collect();
    assert_eq!(names, ["Report (3).MD", "report.md"]);
    // A rejected one gives its name back.
    let (fourth, handed) = name("notes.txt");
    w.decide(&handed, false);
    assert_eq!(
        (fourth, name("notes.txt").0),
        ("notes.txt".to_owned(), "notes.txt".to_owned())
    );
}

/// E04-REQ-18: a link to another domain, to a node that is not here or is archived, and
/// no link at all are refused by the same words, wherever they stand; nothing is proposed.
#[test]
fn every_link_that_names_nothing_here_is_refused_alike() {
    let w = World::new();
    let gone = w.server.bind_node("gone-entry", "Collection", "Gone");
    w.server.set_node_lifecycle(&gone, "archived");
    w.replica.pull();
    let links = [
        node_link("quayside", &w.place),
        node_link(DOMAIN, "01JF0000000000000000000099"),
        node_link(DOMAIN, &gone),
        "keeper://d/alpha/nodes/x".to_owned(),
        "https://example.com/".to_owned(),
        String::new(),
    ];
    for link in links {
        for more in [
            json!({"place": link}),
            json!({"sources": [node_link(DOMAIN, &w.note), link]}),
        ] {
            let refused = w.hand_in("report.md", more).expect_err("refused");
            assert_eq!(refused, unknown_link(), "{link}");
        }
    }
    assert!(w.server.proposals().is_empty());
}

/// E04-REQ-20: a note its person made offline has no row that the gate could ask, so a
/// program's put in its place is refused by the put itself. The note stays the one that
/// waits, and a name nobody has there is the program's to take.
#[test]
fn a_put_never_takes_the_place_of_a_note_still_on_its_way() {
    let w = World::new();
    let here = tempfile::tempdir().expect("a folder");
    let own = here.path().join("Idea.md");
    std::fs::write(&own, b"My own words.\n").expect("written");
    w.replica.set_online(false);
    let at = |path: &str| crate::Target::Path {
        drive: "notes".to_owned(),
        path: path.to_owned(),
    };
    let kept = w
        .files
        .put_by(&own, &at("inbox/Idea.md"), true, &mut |_| {})
        .expect("queued");
    assert_eq!(kept.outcome, crate::PutOutcome::Queued);

    let put = |path: &str| {
        let input = json!({"target": {"server": SERVER_URL, "domain": DOMAIN}, "drive": "notes",
                           "path": path, "content": "b3ZlciBpdAo="});
        let input = serde_json::from_value(input).expect("an input");
        crate::module::put_as(&w.files, &input, true)
    };
    for path in ["inbox/Idea.md", "Inbox/idea.MD"] {
        let refused = put(path).expect_err("refused");
        let said = (refused.code, refused.reason.as_str());
        assert_eq!(said, (ErrorCode::Conflict, "waits_in_inbox"), "{path}");
    }
    assert_eq!(put("inbox/Other.md").expect("queued")["outcome"], "queued");

    w.replica.set_online(true);
    w.files.flush().expect("sent");
    let entries = w.server.entries();
    let idea = entries.iter().find(|entry| entry.name == "Idea.md");
    let size = u64::try_from(b"My own words.\n".len()).expect("a size");
    assert_eq!(idea.expect("the note").size, Some(size));
    // Now it lies there, and the put plans a replace of it.
    w.replica.pull();
    assert_eq!(
        put("inbox/Idea.md").expect_err("refused").reason,
        "waits_in_inbox"
    );
    assert_eq!(put("A/plan.md").expect("saved")["outcome"], "accepted");
}

/// What cannot be a hand-in is refused before anything is sent.
#[test]
fn what_cannot_be_handed_in_is_refused() {
    let w = World::new();
    let note = node_link(DOMAIN, &w.note);
    // Nothing is meant for the inbox, for a drive's top or for the domain itself.
    let named =
        |id: &str, title: &str| node_link(DOMAIN, &w.server.bind_node(id, "Collection", title));
    let root = w.server.entry(&w.review).expect("review").parent_id;
    let root = w.server.entry(&root).expect("inbox").parent_id;
    let (inbox, top) = (named(&w.review, "review"), named(&root, "notes"));
    let whole = w.server.bind_node("whole", "Collection", "alpha");
    w.server
        .set_node_properties(&whole, json!({"okf:profile_version": 5}));
    w.replica.pull();
    for (name, more, reason) in [
        ("a/b.md", json!({}), "name"),
        ("..", json!({}), "name"),
        (".hidden.md", json!({}), "name"),
        ("report.md", json!({"content": "not base64!"}), "content"),
        (
            "report.md",
            json!({"sources": vec![note.clone(); 9]}),
            "sources",
        ),
        // A note is no place.
        ("report.md", json!({"place": note}), "place"),
        ("report.md", json!({"place": inbox}), "place"),
        ("report.md", json!({"place": top}), "place"),
        (
            "report.md",
            json!({"place": node_link(DOMAIN, &whole)}),
            "place",
        ),
        ("report.md", json!({"drive": "archive"}), "no_review_folder"),
    ] {
        let refused = w.hand_in(name, more).expect_err("refused");
        assert_eq!(refused.reason, reason, "{name}");
    }
    assert!(w.server.proposals().is_empty());
    // Nobody at this device's command line hands in: no record would keep its place.
    let input = json!({"target": {"server": SERVER_URL, "domain": DOMAIN}, "name": "report.md",
                       "content": ""});
    let refused = crate::module::answer(&w.files, "files.hand_in", input).expect_err("refused");
    assert_eq!(refused, elsewhere());
}

/// graph-modules E06 S6: the graph is given a file whole, whatever its bytes are,
/// or a sentence; and the folder it takes for the mark of a drive is the one
/// keeper makes there.
#[test]
fn the_graph_is_given_a_file_whole_or_told_why() {
    use crate::module::{entry_file, AWAY};
    let w = World::new();
    let plan = crate::Target::Path {
        drive: "notes".to_owned(),
        path: "A/plan.md".to_owned(),
    };
    let plan = w.files.resolve(&plan).expect("the plan").id;
    let file = entry_file(&w.files, &plan).expect("its file");
    assert_eq!(std::fs::read(file).expect("read"), b"A plan.\n");
    let source = w.replica.source(DOMAIN);
    let elsewhere = tempfile::tempdir().expect("state");
    let away = Files::new(SERVER_URL, source, None, &Layout::under(elsewhere.path()));
    let away = away.expect("the files");
    assert_eq!(entry_file(&away, &plan), Err(AWAY.to_owned()));
    assert!(entry_file(&w.files, "no-entry").is_err());
    assert_eq!(
        keeper_folder::volume::MARKER_DIR,
        keeper_graph_api::DRIVE_MARK
    );
}
