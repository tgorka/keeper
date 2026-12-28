//! Changes that rely on what their caller read (keeperbook, review 2 findings 3 to 5): a put on
//! one revision, a put of a new file only, and a delete of one revision. Two callers race for
//! each: one wins, the other is refused, and nothing anybody wrote is gone or copied.

use std::sync::{Arc, Barrier};
use std::time::Duration;

use base64::Engine as _;
use keeper_accounts_api::Role;
use keeper_files::module::{answer, put};
use keeper_files::readonly::{ReadOnlyEntryVm, Writes};
use keeper_files::{Files, Layout};
use keeper_files_api::catalogue::PutInput;
use keeper_files_api::rows::Lifecycle;
use keeper_runtime_api::{ErrorCode, OpError};
use keeper_testkit::files::FilesReplica;
use serde_json::{json, Value};
use tempfile::TempDir;

use crate::phone::{transfer, World, DRIVE, SERVER_URL};

const DOMAIN: &str = "alpha";

struct Device {
    replica: Arc<FilesReplica>,
    state: TempDir,
}

impl Device {
    fn new(world: &World, client: &str) -> Self {
        let replica = FilesReplica::new(Arc::clone(&world.server), "ana", client, Role::Editor);
        for unit in keeper_files::units(DOMAIN, "ana", client) {
            keeper_ports::Replica::subscribe(replica.as_ref(), unit).expect("subscribe");
        }
        replica.pull();
        let device = Self {
            replica,
            state: TempDir::new().expect("state"),
        };
        device.files(world).subscribe_drives().expect("drives");
        device.replica.pull();
        device
    }

    /// The domain as each call opens it.
    fn files(&self, world: &World) -> Files {
        Files::new(
            SERVER_URL,
            self.replica.source(DOMAIN),
            Some(transfer(world, self.state.path())),
            &Layout::under(self.state.path()),
        )
        .expect("files")
        .with_receipt_wait(Duration::from_millis(500))
    }

    fn revision(&self, world: &World, entry: &str) -> String {
        self.replica.pull();
        world.server.entry(entry).expect("the entry").revision
    }
}

fn put_input(more: Value, bytes: &[u8]) -> PutInput {
    let mut input = json!({
        "target": {"server": SERVER_URL, "domain": DOMAIN},
        "content": base64::engine::general_purpose::STANDARD.encode(bytes),
    });
    for (key, value) in more.as_object().expect("fields") {
        input[key] = value.clone();
    }
    serde_json::from_value(input).expect("a put")
}

fn delete(files: &Files, (entry, revision): &(String, String)) -> Result<Value, OpError> {
    let input = json!({
        "target": {"server": SERVER_URL, "domain": DOMAIN},
        "entry": entry,
        "expected_revision": revision,
    });
    answer(files, "files.delete", input)
}

fn delete_input(entry: &str, revision: &str) -> (String, String) {
    (entry.to_owned(), revision.to_owned())
}

fn refused(answer: Result<Value, OpError>, reason: &str) -> Value {
    let error = answer.expect_err(reason);
    assert_eq!(error.reason, reason, "{error:?}");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(!error.retryable);
    error.data.expect("what is there instead")["detail"].clone()
}

fn live_names(world: &World) -> Vec<String> {
    let mut names: Vec<String> = world
        .server
        .entries()
        .into_iter()
        .filter(|entry| entry.lifecycle == Lifecycle::Live && entry.content_id.is_some())
        .map(|entry| entry.name)
        .collect();
    names.sort();
    names
}

/// Both callers at once, each on a thread of its own.
fn race(
    device: &Device,
    world: &World,
    ask: impl Fn(&Files, usize) -> Result<Value, OpError> + Sync,
) -> Vec<Result<Value, OpError>> {
    let start = Barrier::new(2);
    std::thread::scope(|scope| {
        let callers: Vec<_> = (0..2)
            .map(|who| {
                let (start, ask) = (&start, &ask);
                let files = device.files(world);
                scope.spawn(move || {
                    start.wait();
                    ask(&files, who)
                })
            })
            .collect();
        callers
            .into_iter()
            .map(|caller| caller.join().expect("no panic"))
            .collect()
    })
}

#[test]
fn a_put_on_a_revision_that_went_by_is_refused_and_writes_nothing() {
    let world = World::new();
    let page = world.file(&world.root, "p.html", b"one");
    let device = Device::new(&world, "dev.1");
    let files = device.files(&world);
    let read = device.revision(&world, &page);
    let done = put(
        &files,
        &put_input(json!({"entry": page, "expected_revision": read}), b"two"),
    )
    .expect("at its revision");
    assert_eq!(done["outcome"], "accepted");
    let now = device.revision(&world, &page);
    assert_eq!(done["revision"], now.as_str());
    assert_ne!(now, read);

    let detail = refused(
        put(
            &files,
            &put_input(json!({"entry": page, "expected_revision": read}), b"late"),
        ),
        "files.changed",
    );
    assert_eq!(
        detail,
        json!({"entry_id": page, "revision": now, "waiting": false})
    );

    // The device has not heard of a newer one: the server refuses in its place.
    let cid = world.store.seed(b"elsewhere");
    world.server.replace_file("owner", &page, &cid, 9);
    refused(
        put(
            &files,
            &put_input(json!({"entry": page, "expected_revision": now}), b"late"),
        ),
        "files.changed",
    );
    assert_eq!(
        world.server.entry(&page).expect("the page").content_id,
        Some(cid)
    );
    assert_eq!(live_names(&world), ["p.html"], "and no conflict copy");
    assert!(files.pending().expect("queue").is_empty());
}

#[test]
fn two_callers_on_one_revision_do_not_write_over_each_other() {
    let world = World::new();
    let device = Device::new(&world, "dev.1");
    for turn in 0..12 {
        let page = world.file(&world.root, &format!("p{turn}.html"), b"one");
        let read = device.revision(&world, &page);
        let mut answers = race(&device, &world, |files, who| {
            let bytes = format!("by {who}");
            let more = json!({"entry": page, "expected_revision": read});
            put(files, &put_input(more, bytes.as_bytes()))
        });
        answers.sort_by_key(Result::is_err);
        let [won, lost] = answers.try_into().expect("two answers");
        let won = won.expect("one wins");
        assert_eq!(won["outcome"], "accepted");
        refused(lost, "files.changed");
        let there = world.server.entry(&page).expect("the page");
        assert_eq!(there.content_id.as_deref(), won["content_id"].as_str());
    }
    assert_eq!(live_names(&world).len(), 12);
}

#[test]
fn offline_a_put_waits_at_its_revision_and_a_second_one_is_refused() {
    let world = World::new();
    let page = world.file(&world.root, "p.html", b"one");
    let device = Device::new(&world, "dev.1");
    let files = device.files(&world);
    let read = device.revision(&world, &page);
    device.replica.set_online(false);
    let more = json!({"entry": page, "expected_revision": read});
    let kept = put(&files, &put_input(more.clone(), b"two")).expect("kept");
    assert_eq!(kept["outcome"], "queued");
    assert!(kept.get("revision").is_none());
    let detail = refused(put(&files, &put_input(more, b"three")), "files.changed");
    assert_eq!(detail["waiting"], true);
    refused(delete(&files, &delete_input(&page, &read)), "files.changed");

    device.replica.set_online(true);
    files.flush().expect("sent");
    assert_eq!(world.live_copies(), Vec::<String>::new());
    let cid = world.server.entry(&page).expect("the page").content_id;
    assert_eq!(cid.as_deref(), kept["content_id"].as_str());
}

#[test]
fn a_new_file_takes_no_name_that_is_taken() {
    let world = World::new();
    world.file(&world.root, "Straße.html", b"theirs");
    let device = Device::new(&world, "dev.1");
    let files = device.files(&world);
    let new = |path: &str| json!({"drive": DRIVE, "path": path, "create": true});
    refused(
        put(&files, &put_input(new("STRASSE.html"), b"mine")),
        "files.exists",
    );
    assert_eq!(live_names(&world), ["Straße.html"]);

    // A name another device took, of which this one has not heard.
    world.file(&world.root, "new.html", b"theirs");
    refused(
        put(&files, &put_input(new("NEW.html"), b"mine")),
        "files.exists",
    );
    assert_eq!(live_names(&world), ["Straße.html", "new.html"]);

    // A name a waiting put takes.
    device.replica.set_online(false);
    let kept = put(&files, &put_input(new("train.html"), b"mine")).expect("kept");
    assert_eq!(kept["outcome"], "queued");
    refused(
        put(&files, &put_input(new("Train.html"), b"again")),
        "files.exists",
    );
}

#[test]
fn two_callers_make_one_file_of_one_name() {
    let world = World::new();
    let device = Device::new(&world, "dev.1");
    for turn in 0..12 {
        let answers = race(&device, &world, |files, who| {
            let path = [format!("Page {turn}.html"), format!("page {turn}.html")][who].clone();
            let more = json!({"drive": DRIVE, "path": path, "create": true});
            put(files, &put_input(more, format!("by {who}").as_bytes()))
        });
        let (won, lost): (Vec<_>, Vec<_>) = answers.into_iter().partition(Result::is_ok);
        assert_eq!((won.len(), lost.len()), (1, 1));
        for answer in lost {
            refused(answer, "files.exists");
        }
        device.replica.pull();
    }
    assert_eq!(live_names(&world).len(), 12);
}

#[test]
fn a_delete_takes_only_the_revision_that_was_read() {
    let world = World::new();
    let copy = world.file(&world.root, "copy.html", b"one");
    let device = Device::new(&world, "dev.1");
    let files = device.files(&world);
    let read = device.revision(&world, &copy);
    // Somebody writes into it, and this device has not heard of it.
    let cid = world.store.seed(b"a fresh stroke");
    world.server.replace_file("owner", &copy, &cid, 14);
    refused(delete(&files, &delete_input(&copy, &read)), "files.changed");
    let now = device.revision(&world, &copy);
    let detail = refused(delete(&files, &delete_input(&copy, &read)), "files.changed");
    assert_eq!(detail["revision"], now.as_str());
    assert_eq!(live_names(&world), ["copy.html"]);
    delete(&files, &delete_input(&copy, &now)).expect("at its revision");
    assert!(live_names(&world).is_empty());
}

/// The file `id` as a person's listing of the drive's top has it.
fn listed(files: &Files, id: &str) -> ReadOnlyEntryVm {
    let page = files.read_only_listing(Some(Writes::Open), DRIVE, "");
    let entries = page.expect("a listing").entries;
    entries
        .into_iter()
        .find(|one| one.id == id)
        .expect("listed")
}

/// An agent's edit carries no time, and may be as long as what it replaces: what a person was
/// shown of the file is then told from what it is now by its revision alone.
#[test]
fn a_listing_names_the_revision_a_delete_relies_on() {
    let world = World::new();
    let copy = world.file(
        &world.root,
        "week 1.sync-conflict-x.md",
        b"row at first light",
    );
    let device = Device::new(&world, "dev.1");
    let files = device.files(&world);
    let shown = listed(&files, &copy);
    assert_eq!(shown.revision, device.revision(&world, &copy));

    let cid = world.store.seed(b"row at early light");
    world.server.replace_file("agent", &copy, &cid, 18);
    device.replica.pull();
    let now = listed(&files, &copy);
    let looks = |one: &ReadOnlyEntryVm| (one.id.clone(), one.path.clone(), one.size, one.mtime_ms);
    assert_eq!(looks(&now), looks(&shown));
    assert_ne!(now.revision, shown.revision);
    refused(
        delete(&files, &delete_input(&copy, &shown.revision)),
        "files.changed",
    );
    assert_eq!(live_names(&world), ["week 1.sync-conflict-x.md"]);
    delete(&files, &delete_input(&copy, &now.revision)).expect("as it is listed now");
    assert!(live_names(&world).is_empty());
}

/// What was saved here and is not sent yet is in no revision, so a person's listing says that it waits.
#[test]
fn a_listing_says_that_a_save_waits_here() {
    let world = World::new();
    let copy = world.file(&world.root, "week 1.sync-conflict-x.md", b"one");
    let device = Device::new(&world, "dev.1");
    let files = device.files(&world);
    let before = listed(&files, &copy);
    assert!(!before.unsent);
    device.replica.set_online(false);
    let saved = json!({"entry": copy, "expected_revision": before.revision});
    put(&files, &put_input(saved, b"more of it")).expect("it waits");
    let shown = listed(&files, &copy);
    assert!(shown.unsent);
    assert_eq!(shown.revision, before.revision);
}

/// As it was before the listing told of it: a delete by revision is refused while a save waits.
#[test]
fn a_delete_by_revision_is_refused_as_before_while_a_save_waits() {
    let world = World::new();
    let copy = world.file(&world.root, "copy.html", b"one");
    let device = Device::new(&world, "dev.1");
    let files = device.files(&world);
    let read = device.revision(&world, &copy);
    device.replica.set_online(false);
    let saved = json!({"entry": copy, "expected_revision": read});
    put(&files, &put_input(saved, b"more of it")).expect("it waits");
    for online in [false, true] {
        device.replica.set_online(online);
        let detail = refused(delete(&files, &delete_input(&copy, &read)), "files.changed");
        assert_eq!(detail["waiting"], true, "online: {online}");
    }
    assert_eq!(live_names(&world), ["copy.html"]);
}

/// One writes into the file as the other deletes it: whichever comes first, the bytes of an
/// accepted put are never deleted by somebody who had not read them.
#[test]
fn a_delete_and_a_put_in_a_race_lose_nothing() {
    let world = World::new();
    let device = Device::new(&world, "dev.1");
    for turn in 0..12 {
        let page = world.file(&world.root, &format!("p{turn}.html"), b"one");
        let read = device.revision(&world, &page);
        let answers = race(&device, &world, |files, who| {
            if who == 0 {
                delete(files, &delete_input(&page, &read))
            } else {
                let more = json!({"entry": page, "expected_revision": read});
                put(files, &put_input(more, b"two"))
            }
        });
        let there = world.server.entry(&page).expect("the row");
        match (&answers[0], &answers[1]) {
            (Ok(_), Err(_)) => assert_ne!(there.lifecycle, Lifecycle::Live),
            (Err(lost), Ok(won)) => {
                assert_eq!(lost.reason, "files.changed");
                assert_eq!(there.lifecycle, Lifecycle::Live);
                assert_eq!(there.content_id.as_deref(), won["content_id"].as_str());
            }
            both => panic!("one of the two is done: {both:?}"),
        }
    }
    assert_eq!(world.live_copies(), Vec::<String>::new());
}

#[test]
fn what_does_not_go_together_is_refused_before_anything_is_read() {
    let world = World::new();
    let page = world.file(&world.root, "p.html", b"one");
    let device = Device::new(&world, "dev.1");
    let files = device.files(&world);
    let place = json!({"drive": DRIVE, "path": "p.html"});
    for more in [
        json!({"entry": page, "expected_revision": "1", "create": true}),
        json!({"entry": page, "create": true}),
        json!({"drive": place["drive"], "path": place["path"], "expected_revision": "1"}),
        json!({"entry": page, "expected_revision": "1", "propose": true}),
    ] {
        let error = put(&files, &put_input(more.clone(), b"x")).expect_err("a usage error");
        assert_eq!(error.code, ErrorCode::InvalidArgument, "{more}");
    }
    assert_eq!(live_names(&world), ["p.html"]);
}
