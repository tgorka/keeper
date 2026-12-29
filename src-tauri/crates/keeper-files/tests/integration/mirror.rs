//! graph-modules E11 S1: a folder that follows a source, brought by a tool
//! that may write only there. The stand-in server judges every change by the
//! contract's rules, the stand-in store holds the bytes.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::grant::FileItem;
use keeper_accounts_api::Role;
use keeper_files::mirror::{ChangeList, ConflictKind, MirrorReport};
use keeper_files::{Files, FilesError, Layout};
use keeper_files_api::caller::{Caller, GrantRef};
use keeper_files_api::names::FileMode;
use keeper_files_api::refusal::Code;
use keeper_files_api::rows::{Kind, Lifecycle};
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::written::{MarkStays, WrittenMarks};
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use serde_json::{json, Value};
use tempfile::TempDir;

const SERVER_URL: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DRIVE: &str = "main";
const TOOL: &str = "tool-1";
const CLIENT: &str = "tool-1.runner-1";
const PERSON: &str = "ada";
const PART_BYTES: u64 = 65_536;

/// A drive with `files/code` in it, the one folder the tool may write.
struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
    root: String,
    files: String,
    code: String,
    stage: TempDir,
}

/// A drive's live files: path below `files/code` → content and mode.
type Holds = BTreeMap<String, (Vec<u8>, FileMode)>;

impl World {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        // The server reads a staged upload back when a change names it.
        let staged = Arc::clone(&store);
        server.set_objects(move |content| staged.prepare_naming(content));
        let root = server.create_drive("owner", DRIVE);
        let files = server.mkdir("owner", &root, "files");
        let code = server.mkdir("owner", &files, "code");
        let world = Self {
            server,
            store,
            root,
            files,
            code,
            stage: TempDir::new().expect("stage"),
        };
        world.grants_while(|| true);
        world
    }

    /// The store grants an upload as the server does, for a live folder or a
    /// live file, and while `open` says so.
    fn grants_while(&self, open: impl Fn() -> bool + Send + Sync + 'static) {
        let server = Arc::downgrade(&self.server);
        self.store.set_target_check(move |target| {
            let live = |id: &Value, kind: Kind| {
                server
                    .upgrade()
                    .and_then(|server| server.entry(id.as_str()?))
                    .is_some_and(|e| e.lifecycle == Lifecycle::Live && e.kind == kind)
            };
            let named = match target.get("entry_id") {
                Some(id) => live(id, Kind::File),
                None => live(&target["parent_id"], Kind::Dir),
            };
            open() && named
        });
    }

    /// The runner: a tool that may write below `roots`, on a state of its own.
    fn runner(&self, roots: &[&str]) -> Runner {
        let caller = Caller::Tool {
            actor_id: TOOL.to_owned(),
            grant: GrantRef {
                grant_id: "g1".to_owned(),
                grant_revision: "1".to_owned(),
            },
            files: vec![FileItem {
                roots: roots.iter().map(|root| (*root).to_owned()).collect(),
                classes: vec!["read".to_owned(), "write".to_owned()],
                mode: "apply".to_owned(),
            }],
            verified_uploads: Vec::new(),
        };
        let replica = FilesReplica::with_caller(Arc::clone(&self.server), caller, CLIENT);
        for unit in keeper_files::units(DOMAIN, TOOL, CLIENT) {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();
        let state = TempDir::new().expect("state");
        let files = Files::new(
            SERVER_URL,
            replica.source(DOMAIN),
            Some(self.transfer(state.path())),
            &Layout::under(state.path()),
        )
        .expect("files")
        .with_receipt_wait(Duration::from_millis(500));
        files.subscribe_drives().expect("drives");
        replica.pull();
        Runner {
            replica,
            files,
            _state: state,
        }
    }

    fn transfer(&self, state: &Path) -> Arc<dyn ScopedFileTransfer> {
        let wait = Duration::from_secs(5);
        let slot = StoreSlot::default();
        slot.set(
            announced_store(&self.store.server_url(), DOMAIN, self.store.token(), wait)
                .expect("store"),
        );
        let grants = Arc::new(
            HttpGrants::new(&self.store.base_url(), self.store.token(), wait).expect("grants"),
        );
        let mut config = TransferConfig::contract(state.join("plans"));
        config.threshold = PART_BYTES;
        config.part_bytes = PART_BYTES;
        Arc::new(
            StoreTransfer::new(grants, &self.store.base_url(), slot, config).expect("transfer"),
        )
    }

    /// Stage `bytes` and answer the item that brings them to `path`.
    fn put(&self, path: &str, bytes: &[u8]) -> Value {
        let from = format!(
            "{:03}",
            std::fs::read_dir(self.stage.path()).unwrap().count()
        );
        std::fs::write(self.stage.path().join(&from), bytes).expect("staged");
        json!({"path": path, "from": from, "executable": false})
    }

    fn list(&self, items: &[Value]) -> ChangeList {
        parse(&json!({"version": 1, "complete": false, "items": items}))
    }

    /// `files/code` as the server holds it.
    fn holds(&self) -> Holds {
        let mut out = Holds::new();
        for entry in self.server.entries() {
            if entry.lifecycle != Lifecycle::Live || entry.kind != Kind::File {
                continue;
            }
            if let Some(path) = self.path(&entry.id) {
                let bytes = self.store.object(entry.content_id.as_deref().unwrap());
                let before = out.insert(path.clone(), (bytes.expect("bytes"), entry.mode));
                assert!(before.is_none(), "{path} stands twice");
            }
        }
        out
    }

    /// The live folders below `files/code`.
    fn folders(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .server
            .entries()
            .into_iter()
            .filter(|e| e.lifecycle == Lifecycle::Live && e.kind == Kind::Dir && e.id != self.code)
            .filter_map(|e| self.path(&e.id))
            .collect();
        out.sort();
        out
    }

    /// Where `id` lies below `files/code`.
    fn path(&self, id: &str) -> Option<String> {
        let mut names = Vec::new();
        let mut at = id.to_owned();
        while at != self.code {
            let entry = self.server.entry(&at)?;
            if entry.is_root() {
                return None;
            }
            names.insert(0, entry.name);
            at = entry.parent_id;
        }
        Some(names.join("/"))
    }

    fn entry_at(&self, path: &str) -> String {
        self.server
            .entries()
            .into_iter()
            .filter(|e| e.lifecycle == Lifecycle::Live)
            .find(|e| self.path(&e.id).as_deref() == Some(path))
            .expect(path)
            .id
    }

    /// Somebody else writes `bytes` over the file at `path`.
    fn person_writes(&self, path: &str, bytes: &[u8]) {
        let content = self.store.seed(bytes);
        let size = u64::try_from(bytes.len()).unwrap();
        self.server
            .replace_file(PERSON, &self.entry_at(path), &content, size);
    }
}

struct Runner {
    replica: Arc<FilesReplica>,
    files: Files,
    _state: TempDir,
}

impl Runner {
    fn mirror(&self, world: &World, list: &ChangeList) -> Result<MirrorReport, FilesError> {
        self.replica.pull();
        self.files
            .mirror(DRIVE, &world.code, list, world.stage.path())
    }

    fn done(&self, world: &World, list: &ChangeList) -> MirrorReport {
        self.mirror(world, list).expect("mirrored")
    }
}

fn parse(list: &Value) -> ChangeList {
    ChangeList::parse(list.to_string().as_bytes()).expect("a list")
}

fn removed(path: &str) -> Value {
    json!({"path": path, "removed": true})
}

fn holds(entries: &[(&str, &[u8])]) -> Holds {
    entries
        .iter()
        .map(|(path, bytes)| ((*path).to_owned(), (bytes.to_vec(), FileMode::Normal)))
        .collect()
}

fn kinds(report: &MirrorReport) -> Vec<(&str, ConflictKind)> {
    let conflicts = report.conflicts.iter();
    conflicts.map(|c| (c.path.as_str(), c.kind)).collect()
}

/// The story's proof: 300 files land in one folder in three changes, and the
/// same list again writes nothing and sends nothing.
#[test]
fn three_hundred_files_land_in_three_changes_and_again_write_nothing() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let items: Vec<Value> = (0..300)
        .map(|n| world.put(&format!("app/{n:03}.txt"), format!("file {n}").as_bytes()))
        .collect();
    let list = world.list(&items);
    let before = world.server.events().len();

    let report = runner.done(&world, &list);
    assert_eq!((report.added, report.unchanged), (300, 0));
    let events = world.server.events();
    assert_eq!(events.len() - before, 3);
    let first = &events[before];
    assert_eq!(first.1.len(), 128, "a whole batch");
    let folder = first.1[0].after_value.as_ref().expect("made");
    assert_eq!(
        (&folder["kind"], &folder["name"]),
        (&json!("dir"), &json!("app"))
    );
    let sets: Vec<_> = events[before..]
        .iter()
        .map(|(e, _)| &e.change_set_id)
        .collect();
    assert!(sets[0].is_some() && sets.iter().all(|set| set == &sets[0]));
    assert_eq!(world.holds().len(), 300);
    assert_eq!(world.holds()["app/007.txt"].0, b"file 7");

    let sent = world.store.store_bytes_received();
    let again = runner.done(&world, &list);
    let nothing = MirrorReport {
        unchanged: 300,
        ..MirrorReport::default()
    };
    assert_eq!(again, nothing);
    assert_eq!(world.server.events().len(), before + 3);
    assert_eq!(world.store.store_bytes_received(), sent);
}

/// E11-REQ-11: what somebody else wrote last is neither replaced nor removed,
/// whatever they did to it, and each such file is listed.
#[test]
fn a_file_a_person_changed_is_kept_and_listed() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let first: Vec<Value> = ["edited", "gone", "same", "ours"]
        .iter()
        .map(|name| world.put(&format!("app/{name}"), b"one"))
        .collect();
    runner.done(&world, &world.list(&first));
    world.person_writes("app/edited", b"mine");
    world.person_writes("app/gone", b"mine too");
    world.person_writes("app/same", b"two");
    let before = world.server.entry(&world.entry_at("app/edited")).unwrap();

    let next = world.list(&[
        world.put("app/edited", b"two"),
        removed("app/gone"),
        world.put("app/same", b"two"),
        world.put("app/ours", b"two"),
    ]);
    let report = runner.done(&world, &next);
    assert_eq!(
        (report.changed, report.unchanged, report.removed),
        (1, 1, 0)
    );
    assert_eq!(
        kinds(&report),
        [
            ("app/edited", ConflictKind::ChangedHere),
            ("app/gone", ConflictKind::ChangedHere),
        ]
    );
    assert_eq!(report.conflicts[0].entry_id.as_ref(), Some(&before.id));
    let after = world.server.entry(&before.id).unwrap();
    assert_eq!(after, before, "the entry is not touched");
    let whole: Holds = holds(&[
        ("app/edited", b"mine"),
        ("app/gone", b"mine too"),
        ("app/ours", b"two"),
        ("app/same", b"two"),
    ]);
    assert_eq!(world.holds(), whole);
    // Listed again each run, for as long as it stands.
    assert_eq!(kinds(&runner.done(&world, &next)), kinds(&report));
}

/// A change somebody makes while the bytes are on their way is met at the
/// commit and judged again: it is kept, and the rest still arrives.
#[test]
fn a_change_made_meanwhile_is_kept_too() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    runner.done(
        &world,
        &world.list(&[world.put("a", b"one"), world.put("b", b"one")]),
    );
    let (server, id) = (Arc::downgrade(&world.server), world.entry_at("a"));
    let mine = world.store.seed(b"mine");
    let once = AtomicBool::new(false);
    world.grants_while(move || {
        if !once.swap(true, Ordering::SeqCst) {
            server
                .upgrade()
                .unwrap()
                .replace_file(PERSON, &id, &mine, 4);
        }
        true
    });
    let list = world.list(&[world.put("a", b"two"), world.put("b", b"two")]);
    let report = runner.done(&world, &list);
    assert_eq!((report.changed, report.added), (1, 0));
    assert_eq!(kinds(&report), [("a", ConflictKind::ChangedHere)]);
    assert_eq!(world.holds(), holds(&[("a", b"mine"), ("b", b"two")]));
}

/// INV-4: a run that loses the server after its first batch is continued by
/// the same list. Every file stands once, only what is missing travels, and
/// each change can be reversed, back to what the folder held before.
#[test]
fn a_run_killed_after_its_first_batch_is_continued_and_every_change_reversed() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let old = [
        world.put("app/old.rs", b"old"),
        world.put("app/0.rs", b"0, before"),
    ];
    runner.done(&world, &world.list(&old));
    let (held, before) = (world.holds(), world.server.events().len());

    let mut items = vec![removed("app/old.rs")];
    items.extend((0..200).map(|n| world.put(&format!("app/{n}.rs"), format!("{n}").as_bytes())));
    let list = world.list(&items);
    let (server, replica) = (
        Arc::downgrade(&world.server),
        Arc::downgrade(&runner.replica),
    );
    runner.replica.listen(move |_, _| {
        if server.upgrade().unwrap().events().len() == before + 1 {
            replica.upgrade().unwrap().set_online(false);
        }
        Ok(())
    });
    let cut = runner.mirror(&world, &list).expect_err("cut");
    // The change went, and its answer was lost on the way.
    assert!(matches!(cut, FilesError::Offline(_)), "{cut:?}");
    assert_eq!(world.server.events().len(), before + 1, "one batch went");

    // Another process, another state: nothing was kept but what the drive has.
    let runner = world.runner(&[&world.code]);
    let sent = world.store.store_bytes_received();
    let report = runner.done(&world, &list);
    assert_eq!((report.added, report.unchanged), (73, 127));
    let missing: usize = (127..200).map(|n: usize| n.to_string().len()).sum();
    assert_eq!(
        world.store.store_bytes_received() - sent,
        u64::try_from(missing).unwrap()
    );
    let whole: Holds = (0..200)
        .map(|n| {
            (
                format!("app/{n}.rs"),
                (n.to_string().into_bytes(), FileMode::Normal),
            )
        })
        .collect();
    assert_eq!(world.holds(), whole);

    let owner = Caller::Person {
        actor_id: "owner".to_owned(),
        role: Role::Owner,
        domain_person: true,
    };
    for (n, (event, _)) in world.server.events()[before..].iter().rev().enumerate() {
        let params = json!({
            "version": 1, "request_id": format!("01J{n:023}"), "context_id": null,
            "payload": {"event_id": event.id},
        });
        let reversed = world
            .server
            .command(&owner, "owner.1", "files.reverse", params);
        assert!(reversed.is_ok(), "{n}: {reversed:?}");
    }
    assert_eq!(world.holds(), held);
}

/// Settled with the runner (11.3): a folder renamed only in case, and a file
/// where a folder stood, arrive in one list and nothing of them is skipped.
#[test]
fn a_folder_in_another_case_and_a_file_in_a_folder_s_place_arrive() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let first = [
        world.put("app/docs/deep/a.md", b"a"),
        world.put("app/docs/b.md", b"b"),
        world.put("app/moved/x/y", b"y"),
        world.put("app/stays", b"s"),
    ];
    runner.done(&world, &world.list(&first));
    let next = world.list(&[
        removed("app/docs/b.md"),
        removed("app/docs/deep/a.md"),
        removed("app/moved/x/y"),
        world.put("app/Docs/b.md", b"b"),
        world.put("app/Docs/deep/a.md", b"a"),
        world.put("app/moved", b"a file now"),
    ]);
    let report = runner.done(&world, &next);
    assert_eq!((report.added, report.removed), (3, 3));
    assert_eq!((&report.skipped, &report.conflicts), (&vec![], &vec![]));
    let whole = holds(&[
        ("app/Docs/b.md", b"b"),
        ("app/Docs/deep/a.md", b"a"),
        ("app/moved", b"a file now"),
        ("app/stays", b"s"),
    ]);
    assert_eq!(world.holds(), whole);
    assert_eq!(world.folders(), ["app", "app/Docs", "app/Docs/deep"]);

    // Given again, as after a kill, the new folder is not taken for the old.
    let events = world.server.events().len();
    let again = runner.done(&world, &next);
    assert_eq!((again.unchanged, again.removed), (3, 0));
    assert_eq!(world.server.events().len(), events);
}

/// The run was killed between its last removal and the folder's: the same
/// list drops what it emptied, but no folder of somebody else's.
#[test]
fn an_emptied_folder_goes_with_the_next_call_unless_it_is_not_ours() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let first = [world.put("ours/a", b"a"), world.put("theirs/a", b"a")];
    runner.done(&world, &world.list(&first));
    world.server.delete_entry(PERSON, &world.entry_at("ours/a"));
    let theirs = world.entry_at("theirs");
    world
        .server
        .move_entry(PERSON, &theirs, &world.code, "renamed");
    world
        .server
        .move_entry(PERSON, &theirs, &world.code, "theirs");
    let report = runner.done(
        &world,
        &world.list(&[removed("ours/a"), removed("theirs/a")]),
    );
    assert_eq!(report.removed, 1);
    assert_eq!(world.folders(), ["theirs"]);
}

/// A name the drive cannot hold is left out with its reason, and so is a
/// staged file that is no plain file beside the list. The rest arrives.
#[test]
fn what_cannot_stand_in_a_drive_is_skipped_with_its_reason() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let secret = world.stage.path().parent().unwrap().join("not-staged");
    std::os::unix::fs::symlink(&secret, world.stage.path().join("link")).unwrap();
    std::fs::create_dir(world.stage.path().join("folder")).unwrap();
    let outside = TempDir::new().unwrap();
    std::fs::write(outside.path().join("secret"), b"secret").unwrap();
    std::os::unix::fs::symlink(outside.path(), world.stage.path().join("way-out")).unwrap();
    let from = |path: &str, from: &str| json!({"path": path, "from": from});
    let mut twice = world.put("app/ok", b"other");
    twice["path"] = json!("app/ok");
    let items = [
        world.put("app/ok", b"ok"),
        world.put("app/OK", b"in capitals"),
        world.put("APP/other", b"folder in capitals"),
        world.put("app/ok/below", b"below a file"),
        twice,
        world.put("../beside", b"x"),
        world.put("/etc/passwd", b"x"),
        world.put("app//x", b"x"),
        world.put("app/./x", b"x"),
        world.put("", b"x"),
        world.put(&format!("app/{}", "a".repeat(256)), b"x"),
        world.put("app/nul\0", b"x"),
        from("app/link", "link"),
        from("app/through", "way-out/secret"),
        from("app/up", "../list"),
        from("app/absolute", "/etc/hostname"),
        from("app/folder", "folder"),
        from("app/missing", "nowhere"),
        removed("../../files"),
    ];
    let report = runner.done(&world, &world.list(&items));
    let reasons: Vec<(&str, &str)> = report
        .skipped
        .iter()
        .map(|s| (s.path.as_str(), s.reason.as_str()))
        .collect();
    let (case, name) = (
        "a name that differs from another only in case",
        "a name keeper does not take",
    );
    let outside_list = "its staged file lies outside the list's folder";
    let long = format!("app/{}", "a".repeat(256));
    assert_eq!(
        reasons,
        [
            ("app/OK", case),
            ("APP/other", case),
            ("app/ok/below", "a file stands where its folder would be"),
            ("app/ok", "the list names it twice"),
            ("../beside", name),
            ("/etc/passwd", name),
            ("app//x", name),
            ("app/./x", name),
            ("", name),
            (long.as_str(), name),
            ("app/nul\0", name),
            ("app/link", "a link"),
            ("app/through", "a link"),
            ("app/up", outside_list),
            ("app/absolute", outside_list),
            ("app/folder", "no plain file"),
            ("app/missing", "its staged file is not there"),
            ("../../files", name),
        ]
    );
    assert_eq!(report.added, 1);
    assert_eq!(world.holds(), holds(&[("app/ok", b"ok")]));
}

/// A file that stands already in another case keeps its place, a folder in
/// another case is gone into, and a file somebody gave another name is theirs.
#[test]
fn a_name_that_stands_in_another_case_keeps_its_place() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let first = [
        world.put("Readme.md", b"one"),
        world.put("docs/a", b"a"),
        world.put("Notes", b"one"),
    ];
    runner.done(&world, &world.list(&first));
    let notes = world.entry_at("Notes");
    world
        .server
        .move_entry(PERSON, &notes, &world.code, "NOTES");
    let next = [
        world.put("README.md", b"two"),
        world.put("Docs/b", b"b"),
        world.put("docs", b"a file"),
        world.put("DOCS/c", b"another spelling"),
        world.put("Notes", b"two"),
    ];
    let report = runner.done(&world, &world.list(&next));
    let skipped: Vec<&str> = report.skipped.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(skipped, ["README.md", "docs", "DOCS/c"]);
    assert_eq!(report.skipped[1].reason, "a folder stands in its place");
    assert_eq!(kinds(&report), [("Notes", ConflictKind::ChangedHere)]);
    let whole = holds(&[
        ("NOTES", b"one"),
        ("Readme.md", b"one"),
        ("docs/a", b"a"),
        ("docs/b", b"b"),
    ]);
    assert_eq!(world.holds(), whole);
}

/// A folder renamed only in case that cannot be dropped, because somebody
/// else's file is in it: nothing is taken away, what changed still arrives in
/// the folder that stands, and the same list again writes nothing.
#[test]
fn a_folder_in_another_case_that_must_stay_loses_nothing() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let first = [
        world.put("docs/a", b"a"),
        world.put("docs/deep/b", b"b"),
        world.put("docs/old", b"old"),
    ];
    runner.done(&world, &world.list(&first));
    let note = world.store.seed(b"note");
    let docs = world.entry_at("docs");
    world.server.create_file(PERSON, &docs, "note.md", &note, 4);
    let next = world.list(&[
        removed("docs/a"),
        removed("docs/deep/b"),
        removed("docs/old"),
        world.put("Docs/a", b"a"),
        world.put("Docs/deep/b", b"b, changed"),
        world.put("Docs/new", b"new"),
    ]);
    let report = runner.done(&world, &next);
    let counts = (
        report.added,
        report.changed,
        report.removed,
        report.unchanged,
    );
    assert_eq!(counts, (1, 1, 1, 1));
    assert_eq!((&report.skipped, &report.conflicts), (&vec![], &vec![]));
    let whole = holds(&[
        ("docs/a", b"a"),
        ("docs/deep/b", b"b, changed"),
        ("docs/new", b"new"),
        ("docs/note.md", b"note"),
    ]);
    assert_eq!(world.holds(), whole);
    let events = world.server.events().len();
    assert_eq!(runner.done(&world, &next).unchanged, 3);
    assert_eq!(world.server.events().len(), events);

    // Once the note is gone the source's own changes go on, by its spelling.
    world
        .server
        .delete_entry(PERSON, &world.entry_at("docs/note.md"));
    let last = world.list(&[
        removed("Docs/a"),
        removed("Docs/new"),
        removed("Docs/deep/b"),
    ]);
    assert_eq!(runner.done(&world, &last).removed, 3);
    assert_eq!((world.holds(), world.folders()), (Holds::new(), vec![]));
}

/// One path twice over a file that stands is one change, not a refused one.
#[test]
fn a_path_named_twice_is_brought_once() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    runner.done(&world, &world.list(&[world.put("a", b"one")]));
    let mut twice = world.put("a", b"three");
    twice["path"] = json!("a");
    let list = world.list(&[world.put("a", b"two"), twice]);
    for changed in [1, 0] {
        let report = runner.done(&world, &list);
        assert_eq!((report.changed, report.skipped.len()), (changed, 1));
        assert_eq!(report.skipped[0].reason, "the list names it twice");
    }
    assert_eq!(world.holds(), holds(&[("a", b"two")]));
}

/// A person takes a folder out of the copy while its bytes are on their way:
/// the folder is theirs where they put it, and the copy is made whole again.
#[test]
fn a_folder_taken_out_meanwhile_is_made_again() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    runner.done(&world, &world.list(&[world.put("app/a", b"one")]));
    let (server, app) = (Arc::downgrade(&world.server), world.entry_at("app"));
    let (files, once) = (world.files.clone(), AtomicBool::new(false));
    world.grants_while(move || {
        if !once.swap(true, Ordering::SeqCst) {
            let server = server.upgrade().unwrap();
            server.move_entry(PERSON, &app, &files, "mine");
        }
        true
    });
    let report = runner.done(&world, &world.list(&[world.put("app/a", b"two")]));
    assert_eq!((report.added, report.changed), (1, 0));
    assert_eq!(world.holds(), holds(&[("app/a", b"two")]));
    let mine = world.server.entries();
    let mine = mine.iter().find(|e| e.name == "mine").unwrap();
    assert_eq!(mine.lifecycle, Lifecycle::Live);
}

/// A complete list takes away what it does not name, but only what this tool
/// wrote last; what is somebody else's stays and is listed.
#[test]
fn a_complete_list_removes_only_what_the_tool_wrote_last() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let first: Vec<Value> = ["app/a", "app/gone", "old/deep/b", "old/edited", "linked"]
        .iter()
        .map(|path| world.put(path, b"one"))
        .collect();
    runner.done(&world, &world.list(&first));
    world.person_writes("old/edited", b"mine");
    let theirs = world.store.seed(b"theirs");
    let app = world.entry_at("app");
    world
        .server
        .create_file(PERSON, &app, "notes.md", &theirs, 6);
    let beside = world.store.seed(b"beside");
    world
        .server
        .create_file(PERSON, &world.files, "beside.md", &beside, 6);

    let mut linked = world.put("linked", b"");
    linked["from"] = json!("nowhere");
    let list = parse(&json!({
        "version": 1, "complete": true, "items": [world.put("app/a", b"one"), linked],
    }));
    let report = runner.done(&world, &list);
    assert_eq!((report.removed, report.unchanged), (2, 1));
    assert_eq!(
        kinds(&report),
        [
            ("app/notes.md", ConflictKind::ChangedHere),
            ("old/edited", ConflictKind::ChangedHere),
        ]
    );
    let left = holds(&[
        ("app/a", b"one"),
        ("app/notes.md", b"theirs"),
        ("linked", b"one"),
        ("old/edited", b"mine"),
    ]);
    assert_eq!(world.holds(), left);
    assert_eq!(world.folders(), ["app", "old"]);

    // A folder somebody made or renamed is theirs with all that is in it.
    let old = world.entry_at("old");
    world.server.move_entry(PERSON, &old, &world.code, "theirs");
    let inside = [world.put("theirs/ours", b"brought")];
    runner.done(&world, &world.list(&inside));

    // Nothing listed at all: the tool's own files go, the person's stay.
    let nothing = parse(&json!({"version": 1, "complete": true, "items": []}));
    let report = runner.done(&world, &nothing);
    assert_eq!((report.removed, report.conflicts.len()), (2, 3));
    let left = holds(&[
        ("app/notes.md", b"theirs"),
        ("theirs/edited", b"mine"),
        ("theirs/ours", b"brought"),
    ]);
    assert_eq!(world.holds(), left);
    let beside = world.server.entries();
    assert!(beside
        .iter()
        .any(|e| e.name == "beside.md" && e.lifecycle == Lifecycle::Live));
}

/// `over`: the entry is replaced or removed while it holds that content,
/// whoever wrote it, and is a conflict otherwise.
#[test]
fn an_item_over_a_content_replaces_that_content_alone() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let first: Vec<Value> = ["a", "b", "c", "d"]
        .iter()
        .map(|path| world.put(path, b"one"))
        .collect();
    runner.done(&world, &world.list(&first));
    for path in ["a", "b", "c"] {
        world.person_writes(path, b"mine");
    }
    world.person_writes("b", b"mine again");
    let mine = world.store.seed(b"mine");
    let over = |mut item: Value| {
        item["over"] = json!(mine);
        item
    };
    let list = world.list(&[
        over(world.put("a", b"two")),
        over(world.put("b", b"two")),
        over(removed("c")),
        over(world.put("d", b"two")),
        over(world.put("gone", b"two")),
    ]);
    let report = runner.done(&world, &list);
    assert_eq!((report.changed, report.removed, report.added), (1, 1, 0));
    assert_eq!(
        kinds(&report),
        [
            ("b", ConflictKind::ChangedBoth),
            ("d", ConflictKind::ChangedBoth),
            ("gone", ConflictKind::RemovedHere),
        ]
    );
    assert_eq!(report.conflicts[2].entry_id, None);
    let left = holds(&[("a", b"two"), ("b", b"mine again"), ("d", b"one")]);
    assert_eq!(world.holds(), left);
}

/// graph-modules E04-REQ-22: a file a connection replaces loses the mark that
/// it is its person's own writing, before any of the new bytes goes up; while
/// that waits, the list does.
#[test]
fn a_replaced_file_loses_the_mark_of_its_person_first() {
    /// What was asked, and what the store had received by then.
    #[derive(Default)]
    struct Marks {
        waits: AtomicBool,
        asked: std::sync::Mutex<Vec<(String, u64)>>,
        store: Option<Arc<StandIn>>,
    }
    impl WrittenMarks for Marks {
        fn take_away(&self, entry_id: &str) -> Result<(), MarkStays> {
            let received = self.store.as_ref().map_or(0, |s| s.store_bytes_received());
            let mut asked = self.asked.lock().expect("asked");
            asked.push((entry_id.to_owned(), received));
            if self.waits.load(Ordering::SeqCst) {
                return Err(MarkStays::Waiting);
            }
            Ok(())
        }
    }
    let world = World::new();
    let marks = Arc::new(Marks {
        store: Some(Arc::clone(&world.store)),
        ..Marks::default()
    });
    let runner = world.runner(&[&world.code]);
    let runner = Runner {
        files: runner.files.with_marks(Arc::clone(&marks) as Arc<_>),
        ..runner
    };
    runner.done(&world, &world.list(&[world.put("a", b"one")]));
    assert!(marks.asked.lock().unwrap().is_empty(), "nothing replaced");
    let (note, list) = (world.entry_at("a"), world.list(&[world.put("a", b"two")]));
    let sent = world.store.store_bytes_received();
    marks.waits.store(true, Ordering::SeqCst);
    let waiting = runner.mirror(&world, &list);
    assert!(
        matches!(waiting, Err(FilesError::Offline(_))),
        "{waiting:?}"
    );
    assert_eq!(world.store.store_bytes_received(), sent, "no byte");
    marks.waits.store(false, Ordering::SeqCst);
    assert_eq!(runner.done(&world, &list).changed, 1);
    let asked = marks.asked.lock().unwrap().clone();
    assert_eq!(asked[..2], [(note.clone(), sent), (note.clone(), sent)]);
    assert!(
        asked.len() == 3 && asked[2].1 > sent,
        "seen after: {asked:?}"
    );
}

/// The drive's borders: a top folder, a file, a folder of another drive, the
/// device log and what is gone are no target, and nothing is sent for one.
#[test]
fn only_a_folder_of_the_named_drive_is_a_target() {
    let world = World::new();
    let other = world.server.create_drive("owner", "other");
    let elsewhere = world.server.mkdir("owner", &other, "code");
    let content = world.store.seed(b"x");
    let file = world
        .server
        .create_file(PERSON, &world.files, "file", &content, 1);
    let gone = world.server.mkdir("owner", &world.files, "gone");
    world.server.delete_entry("owner", &gone);
    let runner = world.runner(&[&world.root, &other]);
    let list = world.list(&[world.put("a", b"a")]);
    let events = world.server.events().len();
    let to = |drive: &str, to: &str| {
        runner
            .files
            .mirror(drive, to, &list, world.stage.path())
            .expect_err("refused")
    };
    assert!(matches!(to(DRIVE, &world.root), FilesError::PathRefused(_)));
    assert!(matches!(to(DRIVE, &file), FilesError::NotAFolder(_)));
    assert!(matches!(to(DRIVE, &elsewhere), FilesError::NotFound(_)));
    assert!(matches!(to(DRIVE, &gone), FilesError::NotFound(_)));
    assert!(matches!(
        to("nowhere", &world.code),
        FilesError::NotFound(_)
    ));
    assert!(matches!(
        to(".Keeper-Logs", &world.code),
        FilesError::PathRefused(_)
    ));
    assert_eq!(world.server.events().len(), events);
    assert_eq!(world.store.store_bytes_received(), 0);
}

/// Outside the folders the tool's grant names, the server refuses the change
/// and the command says so for good, instead of trying again.
#[test]
fn a_target_outside_the_tool_s_grant_is_refused() {
    let world = World::new();
    let beside = world.server.mkdir("owner", &world.files, "beside");
    let runner = world.runner(&[&beside]);
    let refused = runner
        .mirror(&world, &world.list(&[world.put("a", b"a")]))
        .expect_err("refused");
    assert!(
        matches!(
            refused,
            FilesError::Refused {
                code: Code::OutsideRoots,
                ..
            }
        ),
        "{refused:?}"
    );
    assert_eq!(world.holds(), Holds::new());
}

/// A server that is slow to answer is asked again under the same request, and
/// the change is made once.
#[test]
fn a_lost_answer_is_asked_for_again() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let before = world.server.events().len();
    let (server, replica) = (
        Arc::downgrade(&world.server),
        Arc::downgrade(&runner.replica),
    );
    let once = AtomicBool::new(false);
    runner.replica.listen(move |_, _| {
        let replica = replica.upgrade().unwrap();
        if server.upgrade().unwrap().events().len() > before && !once.swap(true, Ordering::SeqCst) {
            replica.set_online(false);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(700));
                replica.set_online(true);
            });
        }
        Ok(())
    });
    let report = runner.done(&world, &world.list(&[world.put("a", b"a")]));
    assert_eq!(report.added, 1);
    assert_eq!(world.server.events().len(), before + 1);
}

/// A server still at work on the change when it is asked again says that its
/// outcome is not resolved: that refuses nothing, and its receipt is waited
/// for, many times longer than one of them takes on a server at rest.
#[test]
fn a_change_the_server_is_still_at_work_on_is_waited_for() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let before = world.server.events().len();
    runner.replica.slow_next(Duration::from_secs(4));
    let report = runner.done(&world, &world.list(&[world.put("a", b"a")]));
    assert_eq!(report.added, 1);
    assert_eq!(world.server.events().len(), before + 1);
    assert_eq!(world.holds(), holds(&[("a", b"a")]));
}

/// Its mode is part of a file, a file of nothing is a file, and two files of
/// one content travel once.
#[test]
fn modes_empty_files_and_equal_files_arrive() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let run = |executable: bool| {
        let mut item = world.put("run.sh", b"#!/bin/sh\n");
        item["executable"] = json!(executable);
        item
    };
    let first = [
        run(false),
        world.put("empty", b""),
        world.put("copy.sh", b"#!/bin/sh\n"),
    ];
    assert_eq!(runner.done(&world, &world.list(&first)).added, 3);
    assert_eq!(world.store.store_bytes_received(), 10);
    let report = runner.done(&world, &world.list(&[run(true)]));
    assert_eq!((report.changed, report.unchanged), (1, 0));
    assert_eq!(world.holds()["run.sh"].1, FileMode::Executable);
    assert_eq!(world.holds()["empty"].0, b"");
}

/// A file past the part size goes up in parts and is named only once the
/// store placed it.
#[test]
fn a_large_file_goes_up_in_parts() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let bytes: Vec<u8> = (0..200_000_u32).map(|n| (n % 251) as u8).collect();
    let report = runner.done(&world, &world.list(&[world.put("app/large.bin", &bytes)]));
    assert_eq!(report.added, 1);
    assert_eq!(world.store.parts_accepted().len(), 4);
    assert_eq!(world.holds()["app/large.bin"].0, bytes);
}

/// A list this build does not read is refused before anything is looked at,
/// and the sentence repeats nothing of it.
#[test]
fn a_list_that_does_not_read_is_refused() {
    let one = |item: Value| json!({"version": 1, "items": [item]});
    for (list, said) in [
        (json!({"version": 2, "items": []}), "version 2"),
        (json!({"items": []}), "not a change list"),
        (
            json!({"version": 1, "items": [], "force": true}),
            "not a change list",
        ),
        (one(json!({"path": "private-name"})), "item 0"),
        (
            one(json!({"path": "a", "from": "b", "removed": true})),
            "item 0",
        ),
        (
            one(json!({"path": "a", "from": "b", "over": "HEAD"})),
            "`over`",
        ),
        (
            one(json!({"path": "a", "from": "b", "mode": 7})),
            "not a change list",
        ),
    ] {
        let error = ChangeList::parse(list.to_string().as_bytes()).expect_err("refused");
        assert!(error.contains(said), "{error}");
        assert!(!error.contains("private-name"), "{error}");
    }
}

/// `Files::mirror` fails closed with `NoFileList` when the drive's list is
/// partial (folders present, files absent) or revoked, never sending creates or
/// deletes judged against an incomplete tree.
#[test]
fn mirror_fails_closed_when_drive_list_is_partial_or_revoked() {
    let world = World::new();
    let runner = world.runner(&[&world.code]);
    let _ = runner.done(&world, &world.list(&[world.put("a.txt", b"initial")]));
    runner.replica.pull();

    let unit = keeper_ports::Unit::of(
        keeper_files::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, DRIVE),
    );
    let list = parse(&json!({
        "version": 1,
        "complete": true,
        "items": [world.put("a.txt", b"replacement")],
    }));

    // 1. Partial list: folder rows remain in SQLite while file rows are missing.
    runner.replica.come_in_parts(&unit, false);
    runner
        .replica
        .alter("DELETE FROM files_entries WHERE kind = 'file'");
    let events = world.server.events().len();
    let err = runner
        .files
        .mirror(DRIVE, &world.code, &list, world.stage.path())
        .expect_err("partial mirror must fail closed");
    assert!(
        matches!(err, FilesError::NoFileList(_)),
        "expected NoFileList on partial list, got {err:?}"
    );
    assert_eq!(world.server.events().len(), events, "zero ops sent");

    // 2. Revoked list: fails closed with zero ops sent.
    runner.replica.revoke(unit);
    runner.replica.alter("DELETE FROM files_entries");
    let err = runner
        .files
        .mirror(DRIVE, &world.code, &list, world.stage.path())
        .expect_err("revoked mirror must fail closed");
    assert!(
        matches!(err, FilesError::NoFileList(_)),
        "expected NoFileList on revoked list, got {err:?}"
    );
    assert_eq!(world.server.events().len(), events, "zero ops sent");
}
