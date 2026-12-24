//! graph-modules E12 S4 (D-95): the text from outside that a connection's runner
//! keeps beside a file changed on two sides, over the stand-in server. The runner
//! here writes what the real one does: `<stem>.outside.<ext>` as itself, then the
//! chosen text over the file and the other one away.
#![cfg(feature = "module")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::grant::FileItem;
use keeper_accounts_api::Role;
use keeper_files::module::answer;
use keeper_files::readonly::Writes;
use keeper_files::{Files, Layout, Target};
use keeper_files_api::caller::{Caller, GrantRef};
use keeper_files_api::rows::OriginClass;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use serde_json::{json, Value};
use tempfile::TempDir;

const DOMAIN: &str = "alpha";
const DRIVE: &str = "main";
/// The folder a connection brings its papers into.
const PAPERS: &str = "papers";
const DOCUMENT: &str = "version = 1\nprovider = \"google\"\naccount = \"ana\"\n\
    secret = \"op://connections/ana\"\ninclude = [\"file:doc\"]\nrunner = \"runner-1\"\n\
    target = \"papers\"\ndirection = \"both\"\n";
const MINE: &[u8] = b"# Plan\n\nDig the pond.\n\nPlant tulips.\n";
const THEIRS: &[u8] = b"# Plan\n\nDig the pond.\n\nPlant lilies.\n";

struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
    drive: String,
    /// [`PAPERS`].
    root: String,
    tool: Caller,
}

impl World {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let staged = Arc::clone(&store);
        server.set_objects(move |content| staged.prepare_naming(content));
        let drive = server.create_drive("owner", DRIVE);
        let root = server.mkdir("owner", &drive, PAPERS);
        let tool = Caller::Tool {
            actor_id: "connection-alpha".to_owned(),
            grant: GrantRef {
                grant_id: "g1".to_owned(),
                grant_revision: "1".to_owned(),
            },
            files: vec![FileItem {
                roots: vec![root.clone()],
                classes: vec!["read".to_owned(), "write".to_owned()],
                mode: "apply".to_owned(),
            }],
            verified_uploads: Vec::new(),
        };
        Self {
            server,
            store,
            drive,
            root,
            tool,
        }
    }

    fn command(&self, name: &str, operation: Value) {
        let params = json!({
            "version": 1, "request_id": ulid::Ulid::new().to_string(), "context_id": null,
            "payload": {"operation": operation},
        });
        self.server
            .apply(&self.tool, "connection-alpha.runner-1", name, params)
            .expect("the runner may");
    }

    /// The runner puts `bytes` at `name`, over the file `over` where there is one.
    fn brings(&self, name: &str, bytes: &[u8], over: Option<&str>) -> String {
        let content = self.store.seed(bytes);
        self.server.add_object(&content);
        let id = over.map_or_else(|| ulid::Ulid::new().to_string(), str::to_owned);
        let operation = match over {
            None => json!({
                "op": "create", "id": id, "kind": "file", "parent_id": self.root, "name": name,
                "content_id": content, "size": bytes.len(),
            }),
            Some(_) => json!({
                "op": "replace", "id": id, "expected_revision": self.revision(&id),
                "content_id": content, "size": bytes.len(),
            }),
        };
        self.command("files.put", operation);
        id
    }

    fn takes_away(&self, id: &str) {
        let operation = json!({"op": "delete", "id": id, "expected_revision": self.revision(id)});
        self.command("files.delete", operation);
    }

    fn saves(&self, id: &str, bytes: &[u8]) {
        let content = self.store.seed(bytes);
        self.server
            .replace_file("ana", id, &content, bytes.len() as u64);
    }

    fn revision(&self, id: &str) -> String {
        self.server.entry(id).expect("an entry").revision
    }

    /// `Plan.md` changed here and at its source: the file and the text beside it.
    fn conflict(&self) -> (String, String) {
        let plan = self.brings("Plan.md", b"# Plan\n", None);
        self.saves(&plan, MINE);
        let text = self.brings("Plan.outside.md", THEIRS, None);
        (plan, text)
    }

    fn device(&self) -> Device {
        self.device_that_follows(Some(DOCUMENT), &["ana", "owner"])
    }

    fn device_that_follows(&self, document: Option<&str>, people: &[&str]) -> Device {
        let replica = FilesReplica::new(Arc::clone(&self.server), "ana", "ana.1", Role::Editor);
        for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        if let Some(document) = document {
            replica.hold_connection(DOMAIN, document, people);
        }
        replica.pull();
        let state = TempDir::new().expect("state");
        let files = Files::new(
            "http://stand-in",
            replica.source(DOMAIN),
            Some(transfer(&self.store, state.path())),
            &Layout::under(state.path()),
        )
        .expect("files")
        .with_receipt_wait(Duration::from_millis(500));
        files.subscribe_drives().expect("drives");
        replica.pull();
        Device {
            replica,
            files,
            _state: state,
        }
    }
}

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    _state: TempDir,
}

fn transfer(store: &StandIn, state: &Path) -> Arc<dyn ScopedFileTransfer> {
    let wait = Duration::from_secs(5);
    let (server, base, token) = (store.server_url(), store.base_url(), store.token());
    let slot = StoreSlot::default();
    slot.set(announced_store(&server, DOMAIN, token, wait).expect("store"));
    let grants = Arc::new(HttpGrants::new(&base, token, wait).expect("grants"));
    let config = TransferConfig::contract(state.join("plans"));
    Arc::new(StoreTransfer::new(grants, &base, slot, config).expect("transfer"))
}

impl Device {
    /// The names a person sees in the drive's folder, and which has a text beside
    /// it; then what a program is told of each.
    fn folder(&self) -> (Vec<(String, bool)>, Vec<String>) {
        let shown = self
            .files
            .read_only_listing(Some(Writes::Open), DRIVE, PAPERS)
            .expect("a listing");
        let at = Target::Path {
            drive: DRIVE.to_owned(),
            path: PAPERS.to_owned(),
        };
        let listed = self.files.list(&at).expect("a listing");
        let shown = shown.entries.into_iter();
        let listed = listed.entries.into_iter();
        (
            shown.map(|one| (one.name, one.outside.is_some())).collect(),
            listed.map(|one| one.entry.name).collect(),
        )
    }

    fn versions(&self, id: &str) -> Value {
        let target = json!({"server": "http://stand-in", "domain": DOMAIN});
        let input = json!({"target": target, "entry": id, "limit": 50});
        answer(&self.files, "files.versions", input).expect("versions")
    }

    fn compared(&self, id: &str, from: &str, to: &str, to_entry: &str) -> Value {
        let target = json!({"server": "http://stand-in", "domain": DOMAIN});
        let input = json!({
            "target": target, "entry": id, "from": from, "to": to, "to_entry": to_entry,
        });
        answer(&self.files, "files.compare", input).expect("compared")
    }

    fn reads(&self, id: &str, revision: &str) -> Vec<u8> {
        let at = Target::Entry(id.to_owned());
        let (fetched, version) = self
            .files
            .get_at(&at, Some(revision), &mut |_| {})
            .expect("its bytes");
        let content = version.expect("an older version").content_id;
        let served = self.files.cached_body(DOMAIN, id, Some(&content));
        assert_eq!(served.expect("it is served").file, fetched.file);
        std::fs::read(fetched.file).expect("read")
    }
}

/// INV-2: a person's folder has the file once and says that a text stands beside
/// it; the runner's own listing still has both, or it would bring it again.
#[test]
fn the_pair_is_one_entry_of_its_folder() {
    let world = World::new();
    let (plan, text) = world.conflict();
    let dev = world.device();
    let (shown, listed) = dev.folder();
    assert_eq!(shown, [("Plan.md".to_owned(), true)]);
    assert_eq!(listed, ["Plan.md", "Plan.outside.md"]);

    let at = Target::Path {
        drive: DRIVE.to_owned(),
        path: PAPERS.to_owned(),
    };
    let listing = dev.files.list(&at).expect("a listing");
    let [file, beside] = listing.entries.as_slice() else {
        panic!("two entries: {listing:?}");
    };
    assert_eq!(file.outside.as_deref(), Some(text.as_str()));
    assert_eq!(file.outside_of, None);
    assert_eq!(beside.outside_of.as_deref(), Some(plan.as_str()));

    // The conflict is over: one file, and nothing beside it.
    world.takes_away(&text);
    dev.replica.pull();
    assert_eq!(
        dev.folder(),
        (
            vec![("Plan.md".to_owned(), false)],
            vec!["Plan.md".to_owned()]
        )
    );
}

/// A name alone hides nothing: a person's own file of it, one whose file is gone,
/// and one in a drive that follows nothing are files like any other.
#[test]
fn what_somebody_wrote_stays_a_file_of_its_own() {
    let world = World::new();
    let plan = world.brings("Plan.md", MINE, None);
    let content = world.store.seed(b"my own");
    world
        .server
        .create_file("ana", &world.root, "Plan.outside.md", &content, 6);
    world.brings("Gone.outside.md", THEIRS, None);
    let dev = world.device();
    let names = ["Gone.outside.md", "Plan.md", "Plan.outside.md"].map(|n| (n.to_owned(), false));
    assert_eq!(dev.folder().0, names);
    assert_eq!(dev.versions(&plan).get("outside"), None);

    // One that follows nothing, one whose source is only read, one whose folder is
    // another, and a device the directory has not come to yet.
    let world = World::new();
    let (plan, _) = world.conflict();
    let github = "version = 1\nprovider = \"github\"\naccount = \"ana\"\ninclude = [\"ana/*\"]\n\
        runner = \"runner-1\"\ntarget = \"papers\"\n";
    let elsewhere = DOCUMENT.replace("\"papers\"", "\"papers/ana\"");
    let everyone: &[&str] = &["ana", "owner"];
    for (document, people) in [
        (None, everyone),
        (Some(github), everyone),
        (Some(elsewhere.as_str()), everyone),
        (Some(DOCUMENT), &[]),
    ] {
        let (shown, _) = world.device_that_follows(document, people).folder();
        assert_eq!(shown.len(), 2, "{document:?} {people:?}");
    }
    // What a repository holds under such a name is no version of the file beside it.
    let dev = world.device_that_follows(Some(github), everyone);
    assert_eq!(dev.versions(&plan).get("outside"), None);
}

/// E12-REQ-12: the two texts are compared by the comparison every file's versions
/// have, though each is a version of another entry.
#[test]
fn both_texts_are_compared_line_by_line() {
    let world = World::new();
    let (plan, text) = world.conflict();
    let dev = world.device();
    let (from, to) = (world.revision(&plan), world.revision(&text));
    let answer = dev.compared(&plan, &from, &to, &text);
    assert_eq!(
        (&answer["text"]["added"], &answer["text"]["removed"]),
        (&json!(1), &json!(1))
    );
    let lines = answer["text"]["parts"][0]["lines"].as_array().unwrap();
    let changed: Vec<(&str, &str)> = lines
        .iter()
        .map(|line| {
            let word = |key: &str| line[key].as_str().unwrap();
            (word("change"), word("text"))
        })
        .filter(|(change, _)| *change != "same")
        .collect();
    assert_eq!(
        changed,
        [("removed", "Plant tulips."), ("added", "Plant lilies.")]
    );
    assert_eq!(answer["from"]["origin"], "human");
    assert_eq!(answer["to"]["origin"], "tool");

    // Of what is no text the facts of both are told.
    let deck = world.brings("Talk.pptx", b"PK\0mine", None);
    let other = world.brings("Talk.outside.pptx", b"PK\0other", None);
    dev.replica.pull();
    let answer = dev.compared(
        &deck,
        &world.revision(&deck),
        &world.revision(&other),
        &other,
    );
    assert_eq!(answer["not_compared"], "not_text");
    assert_eq!(answer["to"]["size"], 8);
}

/// E12-REQ-13: whichever text a person kept, the other one is among the file's
/// versions afterwards, and can be read there.
#[test]
fn the_text_that_was_not_chosen_stays_among_the_versions() {
    // The outside one: the runner puts it over the file.
    let world = World::new();
    let (plan, text) = world.conflict();
    let dev = world.device();
    let open = dev.versions(&plan);
    let beside = &open["outside"][0];
    assert_eq!(
        (&beside["entry_id"], &beside["now"]),
        (&json!(text), &json!(true))
    );
    world.brings("Plan.md", THEIRS, Some(&plan));
    world.takes_away(&text);
    dev.replica.pull();
    let kept = dev.versions(&plan);
    assert_eq!(kept.get("outside"), None, "the file holds it itself now");
    let mine = kept["versions"][1]["revision"].as_str().unwrap();
    assert_eq!(dev.reads(&plan, mine), MINE);

    // The one here: the file is as it was, and the runner takes the other away.
    let world = World::new();
    let (plan, text) = world.conflict();
    let to = world.revision(&text);
    world.takes_away(&text);
    let dev = world.device();
    let kept = dev.versions(&plan);
    assert_eq!(kept["versions"].as_array().unwrap().len(), 2);
    let [stood] = kept["outside"].as_array().unwrap().as_slice() else {
        panic!("one text: {kept}");
    };
    assert_eq!(
        (&stood["entry_id"], &stood["now"]),
        (&json!(text), &json!(false))
    );
    assert_eq!(stood["version"]["revision"], json!(to));
    assert_eq!(dev.reads(&text, &to), THEIRS);
    let from = kept["newest"].as_str().unwrap();
    let answer = dev.compared(&plan, from, &to, &text);
    assert_eq!(answer["text"]["added"], 1);

    // It is the file's wherever that lies by now, and no other file's.
    let folder = world.server.mkdir("ana", &world.drive, "Garden");
    world
        .server
        .move_entry("ana", &plan, &folder, "The plan.md");
    let new = world.brings("Plan.md", b"# Another\n", None);
    dev.replica.pull();
    assert_eq!(dev.versions(&plan)["outside"][0]["entry_id"], json!(text));
    assert_eq!(dev.versions(&new).get("outside"), None);
    let texts = dev.files.outside_texts(&Target::Entry(plan)).expect("told");
    assert_eq!(texts[0].version.origin, Some(OriginClass::Tool));
}
