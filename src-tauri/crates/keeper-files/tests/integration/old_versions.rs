//! graph-modules E09 S5: what the server lists of a drive's old versions, what a
//! removed one says, and the owner's start of the removal, over the stand-in
//! server.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::{Files, FilesError, Layout, OldPage, Restored, Started, Target};
use keeper_files_api::retention::{Folder, Layer, OldVersion, Scope, Setting, State, Sum};
use keeper_files_api::versions::FileVersion;
use keeper_files_api::RESERVED_DRIVE;
use keeper_ports::Replica;
use keeper_testkit::blob_id;
use keeper_testkit::files::{FilesReplica, FilesServer, OldVersions};
use tempfile::TempDir;

const SERVER: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DAY: i64 = 24 * 60 * 60 * 1_000;
/// The server's time: nothing here asks another clock.
const NOW: i64 = 1_800_000_000_000;

fn setting(keep_days: u32) -> Setting {
    Setting::new(keep_days, Scope::Media, Vec::new()).expect("a setting")
}

struct World {
    server: Arc<FilesServer>,
    root: String,
}

impl World {
    fn new() -> Self {
        let server = FilesServer::new(DOMAIN);
        let root = server.create_drive("owner", "notes");
        Self { server, root }
    }

    /// `name` in the drive's folder `media`, with one version for each of `bodies`.
    fn film(&self, name: &str, bodies: &[&[u8]]) -> String {
        let folder = self
            .server
            .entries()
            .into_iter()
            .find(|e| e.name == "media");
        let folder = match folder {
            Some(folder) => folder.id,
            None => self.server.mkdir("owner", &self.root, "media"),
        };
        let seed = |body: &[u8]| {
            let cid = blob_id(body);
            self.server.add_object(&cid);
            (cid, body.len() as u64)
        };
        let (first, later) = bodies.split_first().expect("a file holds something");
        let (cid, size) = seed(first);
        let id = self.server.create_file("owner", &folder, name, &cid, size);
        for body in later {
            let (cid, size) = seed(body);
            self.server.replace_file("owner", &id, &cid, size);
        }
        id
    }
}

/// A version of `entry` that was replaced so many days ago, its content `body`.
fn old(entry: &str, revision: &str, body: &[u8], size: u64, days: i64) -> OldVersion {
    let replaced_at_ms = NOW - days * DAY;
    OldVersion {
        entity_id: entry.to_owned(),
        revision: revision.to_owned(),
        content_id: blob_id(body),
        size,
        replaced_at_ms,
        due_at_ms: Some(replaced_at_ms + 90 * DAY),
        removed_at_ms: None,
    }
}

fn gone(version: OldVersion) -> OldVersion {
    OldVersion {
        due_at_ms: None,
        removed_at_ms: Some(NOW - DAY),
        ..version
    }
}

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    dir: TempDir,
}

fn files_over(replica: &Arc<FilesReplica>, dir: &TempDir) -> Files {
    let layout = Layout::under(dir.path());
    Files::new(SERVER, replica.source(DOMAIN), None, &layout)
        .expect("files")
        .with_receipt_wait(Duration::from_millis(500))
}

fn device(world: &World, actor: &str, role: Role) -> Device {
    let client = format!("{actor}.1");
    let replica = FilesReplica::new(Arc::clone(&world.server), actor, &client, role);
    for unit in keeper_files::units(DOMAIN, actor, &client) {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();
    let dir = TempDir::new().expect("state");
    let files = files_over(&replica, &dir);
    files.subscribe_drives().expect("drives");
    replica.pull();
    Device {
        replica,
        files,
        dir,
    }
}

fn listed(dev: &Device, after: Option<&str>, limit: u32) -> OldPage {
    let page = dev.files.old_versions(None, after, limit);
    page.expect("answers").expect("the server knows")
}

fn at(id: &str) -> Target {
    Target::Entry(id.to_owned())
}

/// E09-REQ-22: what may go is said as the server judged it, in its order, each
/// with its file, its date and its size; what waits stands after what is due.
#[test]
fn what_may_go_is_listed_with_its_file_as_the_server_judged_it() {
    let world = World::new();
    let walk = world.film("walk.mp4", &[b"one", b"two", b"three"]);
    let pier = world.film("pier.mp4", &[b"a", b"b"]);
    let folder = Folder {
        path: "files/code".to_owned(),
        keep_days: Some(7),
    };
    let goes_by = Setting::new(90, Scope::Media, vec![folder]).expect("a setting");
    world.server.set_old_versions(OldVersions {
        setting: Some(goes_by.clone()),
        layer: Some(Layer::Drive),
        now_ms: NOW,
        versions: vec![
            old(&walk, "1", b"one", 4_000_000, 91),
            old(&walk, "2", b"two", 9_000_000, 10),
            old(&pier, "1", b"a", 7_000_000, 200),
            // Of a file this device has not heard of yet.
            old("01J00000000000000000000Z99", "4", b"x", 1, 90),
        ],
        ..OldVersions::default()
    });
    let dev = device(&world, "owner", Role::Owner);

    let first = listed(&dev, None, 2);
    assert_eq!(first.page.setting, Some(goes_by));
    assert_eq!(first.page.layer, Some(Layer::Drive));
    assert_eq!(first.page.state, State::Listed);
    assert_eq!(
        (first.page.due.count, first.page.due.bytes),
        (2, 11_000_000)
    );
    assert_eq!(
        (first.page.waiting.count, first.page.waiting.bytes),
        (2, 9_000_001)
    );
    let rest = listed(&dev, first.page.next.as_deref(), 2);
    assert_eq!(rest.page.next, None);
    let said: Vec<_> = first
        .versions
        .iter()
        .chain(&rest.versions)
        .map(|one| (one.path.as_deref(), one.revision.as_str(), one.due))
        .collect();
    assert_eq!(
        said,
        [
            (Some("media/pier.mp4"), "1", true),
            (Some("media/walk.mp4"), "1", true),
            (Some("media/walk.mp4"), "2", false),
            // At its last moment exactly it stays.
            (None, "4", false),
        ]
    );
    assert_eq!(first.versions[0].drive.as_deref(), Some("notes"));
    assert_eq!(first.versions[0].replaced_at_ms, NOW - 200 * DAY);
}

/// D-94: of a device's log the list says that a version is there, and not whose
/// or where: the drive the logs lie in is nobody's to see.
#[test]
fn a_version_of_a_log_is_listed_without_its_name() {
    let world = World::new();
    // The stand-in lets no person lay a file there, so the drive's own entry stands for a log.
    let log = world.server.admin_create_drive(RESERVED_DRIVE);
    let walk = world.film("walk.mp4", &[b"one", b"two"]);
    world.server.set_old_versions(OldVersions {
        setting: Some(setting(90)),
        now_ms: NOW,
        versions: vec![
            old(&log, "1", b"a line", 6, 100),
            old(&walk, "1", b"one", 3, 95),
        ],
        ..OldVersions::default()
    });
    let dev = device(&world, "owner", Role::Owner);
    let others = files_over(&dev.replica, &dev.dir).without_logs();
    let whole = listed(&dev, None, 10);
    assert_eq!(whole.versions[0].drive.as_deref(), Some(RESERVED_DRIVE));
    let page = others.old_versions(None, None, 10).expect("answers");
    let page = page.expect("the server knows");
    let said: Vec<_> = page
        .versions
        .iter()
        .map(|one| (one.drive.as_deref(), one.path.as_deref()))
        .collect();
    assert_eq!(
        said,
        [(None, None), (Some("notes"), Some("media/walk.mp4"))]
    );
    assert_eq!(page.page.due.count, 2);
}

/// E09-REQ-22: a server that is older than the query keeps every version, and
/// that is no error. One that cannot be reached says nothing.
#[test]
fn a_server_without_the_query_keeps_everything() {
    let world = World::new();
    let walk = world.film("walk.mp4", &[b"one", b"two"]);
    let dev = device(&world, "owner", Role::Owner);
    assert_eq!(
        dev.files.old_versions(None, None, 100).expect("answers"),
        None
    );
    let page = dev.files.versions(&at(&walk), None, 50, false);
    let versions = page.expect("the history").versions;
    assert!(versions.iter().all(|one| one.removed_at_ms.is_none()));
    assert_eq!(
        dev.files.start_removal(&setting(90)).expect("answers"),
        Started::Moved,
        "there is no setting to start for"
    );

    dev.replica.set_online(false);
    let error = dev.files.old_versions(None, None, 100).expect_err("away");
    assert!(matches!(error, FilesError::Offline(_)), "{error}");
}

fn versions(dev: &Device, id: &str) -> Vec<FileVersion> {
    let page = dev.files.versions(&at(id), None, 50, false);
    page.expect("the history").versions
}

/// E09-REQ-16: the row of a removed version stays, with who, when and how large,
/// and says when its content went; the others say nothing of it.
#[test]
fn a_removed_version_keeps_its_row_and_says_when_it_went() {
    let world = World::new();
    let walk = world.film("walk.mp4", &[b"one", b"two", b"three"]);
    let dev = device(&world, "owner", Role::Owner);
    let before = versions(&dev, &walk);
    let mut past = vec![gone(old(&walk, "1", b"one", 3, 200))];
    // The removed ones stand last, behind more than a page of others.
    past.extend((0..120).map(|n| old(&walk, &format!("9{n}"), format!("{n}").as_bytes(), 9, 1)));
    world.server.set_old_versions(OldVersions {
        now_ms: NOW,
        versions: past,
        ..OldVersions::default()
    });
    let after = versions(&dev, &walk);
    assert_eq!(after[..2], before[..2]);
    assert_eq!(after[2].removed_at_ms, Some(NOW - DAY));
    let same = FileVersion {
        removed_at_ms: None,
        ..after[2].clone()
    };
    assert_eq!(same, before[2], "who, when and how large stay");
}

/// E09-REQ-17: a removed version is not restored, and the answer says when it
/// went: known before anything is touched, or by the server's refusal when it
/// goes in that very moment.
#[test]
fn a_removed_version_is_not_restored_and_says_when_it_went() {
    let world = World::new();
    let walk = world.film("walk.mp4", &[b"one", b"two"]);
    let server = &world.server;
    let removed = OldVersions {
        now_ms: NOW,
        versions: vec![gone(old(&walk, "1", b"one", 3, 200))],
        ..OldVersions::default()
    };
    let dev = device(&world, "owner", Role::Owner);
    let (events, commands) = (server.events().len(), server.commands());

    // It goes between the look at the list and the write.
    let once = AtomicBool::new(false);
    let (late, then) = (Arc::clone(server), removed.clone());
    dev.replica.listen(move |sql, _| {
        if sql.contains("kg_nodes") && !once.swap(true, Ordering::SeqCst) {
            late.set_old_versions(then.clone());
        }
        Ok(())
    });
    let done = dev.files.restore(&at(&walk), "1", "2").expect("answered");
    assert_eq!(done, Restored::Removed { at_ms: NOW - DAY });
    assert_eq!(server.commands(), commands + 1, "the server refused it");

    let done = dev.files.restore(&at(&walk), "1", "2").expect("answered");
    assert_eq!(done, Restored::Removed { at_ms: NOW - DAY });
    assert_eq!(server.commands(), commands + 1, "nothing was sent");
    assert_eq!(server.events().len(), events);
    assert!(dev.files.pending().expect("queue").is_empty());
}

fn with_setting(world: &World, days: u32) {
    world.server.set_old_versions(OldVersions {
        setting: Some(setting(days)),
        layer: Some(Layer::Drive),
        now_ms: NOW,
        ..OldVersions::default()
    });
}

fn started(world: &World) -> Option<Setting> {
    world.server.old_versions().expect("known").started
}

/// E09-REQ-14: the owner's start is one command, for the setting they were shown.
#[test]
fn the_owner_starts_it_for_the_setting_they_were_shown() {
    let world = World::new();
    with_setting(&world, 90);
    let dev = device(&world, "owner", Role::Owner);
    let commands = world.server.commands();
    let done = dev.files.start_removal(&setting(90)).expect("answered");
    assert_eq!(done, Started::Started);
    assert_eq!(started(&world), Some(setting(90)));
    assert_eq!(world.server.commands(), commands + 1);
    assert_eq!(listed(&dev, None, 1).page.state, State::Started);
}

/// E09-REQ-14: another device changed the days, long before or in the moment
/// between: nothing is started, and it is not sent again by itself.
#[test]
fn a_setting_that_moved_starts_nothing() {
    let world = World::new();
    with_setting(&world, 30);
    let dev = device(&world, "owner", Role::Owner);
    let commands = world.server.commands();
    let done = dev.files.start_removal(&setting(90)).expect("answered");
    assert_eq!(done, Started::Moved);
    assert_eq!(world.server.commands(), commands, "nothing was sent");

    // Between the question what the drive goes by and the start, which the server
    // then judges.
    world
        .server
        .change_old_versions(|known| known.moves_to = Some(setting(180)));
    let done = dev.files.start_removal(&setting(30)).expect("answered");
    assert_eq!(done, Started::Moved);
    assert_eq!(world.server.commands(), commands + 1);
    assert_eq!(listed(&dev, None, 1).page.setting, Some(setting(180)));
    assert_eq!(started(&world), None);
}

/// E09-REQ-14: whoever is no owner is refused, and without the server nothing is
/// started and nothing waits to be.
#[test]
fn nobody_else_starts_it_and_it_never_waits() {
    let world = World::new();
    with_setting(&world, 90);
    let dev = device(&world, "rita", Role::Reviewer);
    let error = dev.files.start_removal(&setting(90)).expect_err("refused");
    assert_eq!(error.to_string(), "refused: Forbidden");

    let dev = device(&world, "owner", Role::Owner);
    dev.replica.set_online(false);
    let commands = world.server.commands();
    let error = dev.files.start_removal(&setting(90)).expect_err("away");
    assert!(matches!(error, FilesError::Offline(_)), "{error}");
    dev.replica.set_online(true);
    dev.files.flush().expect("flush");
    assert_eq!(world.server.commands(), commands);
    assert!(dev.files.pending().expect("queue").is_empty());
    assert_eq!(started(&world), None);
    assert_eq!(Sum { count: 0, bytes: 0 }, listed(&dev, None, 1).page.due);
}

#[cfg(feature = "module")]
mod module {
    use keeper_files::module::{answer, FilesBinding, FilesModule};
    use keeper_files_api::catalogue::{OldVersionsAnswer, RestoreAnswer, StartRemovalAnswer};
    use keeper_runtime::{AppInfo, LocalDispatcher, Relayed, Runtime};
    use keeper_runtime_api::{Door, ErrorCode};
    use serde_json::{json, Value};

    use super::*;

    fn dispatcher(dev: &Arc<Device>, editing: bool) -> LocalDispatcher {
        let held = Arc::clone(dev);
        let module = FilesModule::new(vec![FilesBinding {
            server: SERVER.to_owned(),
            domain: DOMAIN.to_owned(),
            open: Arc::new(move || Ok(files_over(&held.replica, &held.dir))),
        }]);
        let module = if editing { module.editing() } else { module };
        let info = AppInfo {
            version: "0".into(),
            build: "test".into(),
            snapshot_digest: "d".into(),
            module_digests: std::collections::BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        Runtime::build(info, vec![Arc::new(module)])
            .expect("starts")
            .1
    }

    fn start(days: u32) -> Value {
        json!({"target": {"server": SERVER, "domain": DOMAIN},
               "setting": {"keep_days": days, "scope": "media"}})
    }

    /// E09-REQ-14: the person at keeper's own window starts it, once; to a program,
    /// through whichever door, to a command line and to its own answer by id there
    /// is no such operation, whatever they send, and nothing is started.
    #[tokio::test(flavor = "multi_thread")]
    async fn no_door_but_keepers_own_window_reaches_the_start() {
        let world = World::new();
        with_setting(&world, 90);
        let dev = Arc::new(device(&world, "owner", Role::Owner));
        let window = dispatcher(&dev, true);
        let command_line = dispatcher(&dev, false);
        let commands = world.server.commands();
        for input in [start(90), json!({"setting": "nonsense"})] {
            let mut answers = vec![
                command_line
                    .call("files.start_removal", input.clone())
                    .await,
                answer(&dev.files, "files.start_removal", input.clone()),
            ];
            for door in [Door::Mcp, Door::Cli, Door::Web] {
                let relayed = Relayed::Wire(door);
                let id = "files.start_removal";
                answers.push(window.relayed(relayed, id, input.clone()).await);
            }
            for answer in answers {
                let refused = answer.expect_err("no such operation");
                assert_eq!(refused.code, ErrorCode::NotFound);
                assert_eq!(refused.reason, "unknown_operation");
            }
        }
        assert_eq!(world.server.commands(), commands);
        assert_eq!(started(&world), None);

        let moved = window.call("files.start_removal", start(30)).await;
        let moved: StartRemovalAnswer =
            serde_json::from_value(moved.expect("answers")).expect("its shape");
        assert_eq!(moved.outcome, "moved");
        assert_eq!(started(&world), None);
        let done = window.call("files.start_removal", start(90)).await;
        let done: StartRemovalAnswer =
            serde_json::from_value(done.expect("answers")).expect("its shape");
        assert_eq!(done.outcome, "started");
        assert_eq!(started(&world), Some(setting(90)));
        assert_eq!(world.server.commands(), commands + 1);
    }

    /// The answers have the shape the catalogue says, with a server that knows of
    /// old versions and with one that does not.
    #[test]
    fn the_answers_have_the_catalogues_shape() {
        let world = World::new();
        let walk = world.film("walk.mp4", &[b"one", b"two"]);
        let dev = device(&world, "owner", Role::Owner);
        let target = json!({"server": SERVER, "domain": DOMAIN});
        let ask = |id: &str, mut input: Value| {
            input["target"] = target.clone();
            let mut answer = answer(&dev.files, id, input).expect(id);
            answer["at"] = target.clone();
            answer["flushed"] = json!([]);
            answer
        };
        let old_versions = |input| -> OldVersionsAnswer {
            serde_json::from_value(ask("files.old_versions", input)).expect("its shape")
        };
        let none = old_versions(json!({}));
        assert!(!none.known);
        assert_eq!(
            (none.state, none.now_ms, none.next),
            (State::Off, None, None)
        );

        with_setting(&world, 90);
        world.server.change_old_versions(|known| {
            known.versions = vec![gone(old(&walk, "1", b"one", 3, 200))];
        });
        let all = old_versions(json!({}));
        assert!(all.known && all.versions.is_empty());
        assert_eq!(all.setting, Some(setting(90)));
        let one = old_versions(json!({"entry": walk}));
        assert_eq!(one.now_ms, Some(NOW));
        assert_eq!(one.versions[0].removed_at_ms, Some(NOW - DAY));
        assert!(!one.versions[0].due);
        let refused: RestoreAnswer = serde_json::from_value(ask(
            "files.restore",
            json!({"entry": walk, "revision": "1", "over": "2"}),
        ))
        .expect("its shape");
        assert_eq!(refused.outcome, "removed");
        assert_eq!(refused.removed_at_ms, Some(NOW - DAY));
        let much = json!({"target": target, "limit": 101});
        let error = answer(&dev.files, "files.old_versions", much).expect_err("too many");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
    }
}
