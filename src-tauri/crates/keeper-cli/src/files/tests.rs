use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clap::FromArgMatches as _;
use keeper_accounts_api::grant::FileItem;
use keeper_accounts_api::Role;
use keeper_files::{Files, Layout};
use keeper_files_api::caller::{Caller, GrantRef};
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Replica, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use serde_json::{json, Value};
use tempfile::TempDir;

use super::*;
use crate::grammar::{self, Verb};

const SERVER_URL: &str = "http://stand-in";
const DOMAIN: &str = "alpha";
const DRIVE: &str = "notes";
const PART_BYTES: u64 = 65_536;

/// A verb as the command line gives it (story 123.7): a generated one, as
/// its operation's id and input, or one not on the catalogue yet.
enum Call {
    Op(String, Value),
    Fixed(Command),
}

/// `keeper-cli files … <verb>` parsed by keeper-cli's own tree.
fn command(verb: &[&str]) -> Call {
    let verbs: Vec<Verb> = crate::compose::linked()
        .into_iter()
        .map(Verb::linked)
        .collect();
    let mut argv = vec![
        "keeper-cli",
        "files",
        "--state",
        "/x",
        "--url",
        "http://x",
        "--database",
        DOMAIN,
        "--actor",
        "a",
        "--client",
        "a.1",
    ];
    argv.extend_from_slice(verb);
    let matches = crate::root(&verbs)
        .try_get_matches_from(argv)
        .expect("parse cli");
    let (_, module) = matches.subcommand().expect("the files module");
    let (word, vm) = module.subcommand().expect("a verb");
    match verbs.iter().find(|v| v.module == MODULE && v.word == word) {
        Some(v) => {
            let mut input = grammar::input(v, vm).expect("input").input;
            input.insert(
                "target".to_owned(),
                json!({"server": SERVER_URL, "domain": DOMAIN}),
            );
            Call::Op(v.id.clone(), Value::Object(input))
        }
        None => Call::Fixed(Command::from_arg_matches(module).expect("command")),
    }
}

/// Run one verb against an already-opened [`Files`]: a generated one
/// through the module's operation, as the dispatcher runs it once decoded.
fn answer(files: &Files, call: &Call) -> Result<Value, Value> {
    match call {
        Call::Op(id, input) => keeper_files::module::answer(files, id, input.clone())
            .map_err(|error| shaped(Err(error))),
        Call::Fixed(command) => super::answer(files, command),
    }
}

struct World {
    server: Arc<FilesServer>,
    store: Arc<StandIn>,
    folder_a: String,
}

impl World {
    fn new() -> Self {
        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let store_check = Arc::clone(&store);
        server.set_objects(move |cid| store_check.prepare_naming(cid));
        server.set_role("ed", Role::Editor);
        server.set_role("r", Role::Reviewer);
        let root = server.create_drive("owner", DRIVE);
        let folder_a = server.mkdir("owner", &root, "A");
        Self {
            server,
            store,
            folder_a,
        }
    }
}

struct Device {
    replica: Arc<FilesReplica>,
    files: Files,
    dir: TempDir,
}

fn open_device(world: &World, replica: Arc<FilesReplica>, actor: &str, client: &str) -> Device {
    let dir = TempDir::new().expect("tempdir");
    for unit in keeper_files::units(DOMAIN, actor, client) {
        replica.subscribe(unit).expect("subscribe unit");
    }
    replica.pull();
    let files = files_over(world, &replica, dir.path());
    files.subscribe_drives().expect("subscribe drives");
    replica.pull();

    Device {
        replica,
        files,
        dir,
    }
}

/// The way to the world's store, its plans under `dir`.
fn transfer(world: &World, dir: &Path) -> Arc<dyn ScopedFileTransfer> {
    let slot = StoreSlot::default();
    slot.set(
        announced_store(
            &world.store.server_url(),
            DOMAIN,
            world.store.token(),
            Duration::from_secs(5),
        )
        .expect("announced store"),
    );
    let grants = Arc::new(
        HttpGrants::new(
            &world.store.base_url(),
            world.store.token(),
            Duration::from_secs(5),
        )
        .expect("http grants"),
    );
    let mut config = TransferConfig::contract(dir.join("plans"));
    config.threshold = PART_BYTES;
    config.part_bytes = PART_BYTES;
    Arc::new(
        StoreTransfer::new(grants, &world.store.base_url(), slot, config).expect("store transfer"),
    )
}

/// `Files` over `replica`, its state under `dir`, fetching from the world's store.
fn files_over(world: &World, replica: &Arc<FilesReplica>, dir: &Path) -> Files {
    Files::new(
        SERVER_URL,
        replica.source(DOMAIN),
        Some(transfer(world, dir)),
        &Layout::under(dir),
    )
    .expect("open files")
    .with_receipt_wait(Duration::from_millis(500))
}

/// A device as `run` opens it on a fresh state: the units `open` asks for
/// are held, nothing is pulled yet, and rounds run as the replica's owner
/// thread runs them ([`FilesReplica::step_rounds`]).
fn fresh_device(world: &World, caller: Caller, client: &str) -> Device {
    let actor = caller.actor_id().to_owned();
    let replica = FilesReplica::with_caller(Arc::clone(&world.server), caller, client);
    for unit in keeper_files::units(DOMAIN, &actor, client) {
        replica.subscribe(unit).expect("subscribe unit");
    }
    replica.step_rounds();
    let dir = TempDir::new().expect("tempdir");
    let files = files_over(world, &replica, dir.path());
    Device {
        replica,
        files,
        dir,
    }
}

fn person(world: &World, actor: &str, client: &str, role: Role) -> Device {
    let replica = FilesReplica::new(Arc::clone(&world.server), actor, client, role);
    open_device(world, replica, actor, client)
}

fn tool_device(world: &World, mode: &str) -> Device {
    let caller = Caller::Tool {
        actor_id: "tool-1".to_owned(),
        grant: GrantRef {
            grant_id: "g1".to_owned(),
            grant_revision: "1".to_owned(),
        },
        files: vec![FileItem {
            roots: vec![world.folder_a.clone()],
            classes: vec![
                "read".to_owned(),
                "write".to_owned(),
                "reverse_own".to_owned(),
            ],
            mode: mode.to_owned(),
        }],
        verified_uploads: Vec::new(),
    };
    let replica = FilesReplica::with_caller(Arc::clone(&world.server), caller, "tool-1.1");
    open_device(world, replica, "tool-1", "tool-1.1")
}

fn write_local(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, bytes).expect("write local file");
    path
}

fn run_ok(files: &Files, verb: &[&str]) -> Value {
    let cmd = command(verb);
    let mut ans = answer(files, &cmd).expect("expected ok answer");
    ans["ok"] = json!(true);
    assert_eq!(exit_code(&ans), 0);
    ans
}

fn run_err(files: &Files, verb: &[&str]) -> Value {
    let cmd = command(verb);
    answer(files, &cmd).expect_err("expected error answer")
}

#[test]
fn context_verbs_refuse_to_open_an_outbox_with_unsent_writes() {
    let state = TempDir::new().expect("state");
    seed_replica_with_outbox(state.path(), DOMAIN, "a.c");
    let mut args = test_args(state.path(), SERVER_URL, DOMAIN, PathBuf::new());
    for id in [
        "files.context_read",
        "files.context_check",
        "files.context_evidence",
        "files.context_release",
        "files.memory_inspect",
    ] {
        let refusal = open_generated(&mut args, "fixture", id)
            .err()
            .expect("pull-only refusal");
        assert_eq!(refusal["code"], "config");
        assert!(refusal["error"]
            .as_str()
            .expect("message")
            .contains("unsent commits"));
    }
}

#[test]
fn memory_review_uses_a_fresh_replica_and_leaves_pending_changes_alone() {
    let state = TempDir::new().expect("state");
    seed_replica_with_outbox(state.path(), DOMAIN, "a.c");
    let store = StandIn::start(DOMAIN);
    let mut args = test_args(state.path(), &store.server_url(), DOMAIN, PathBuf::new());
    let (source, scratch) = open_generated(&mut args, store.token(), "files.memory_review")
        .expect("independent review replica");
    assert_eq!(args.state, scratch.as_ref().expect("private state").path());
    assert_ne!(args.state, state.path());
    assert_eq!(source.replica.state().outbox, 0);
    source.replica.close();
    source.replica.join();
    drop(scratch);
    assert!(!args.state.exists());
    args.state = state.path().to_owned();
    assert!(open_pull_only(&args, store.token(), &[])
        .err()
        .expect("unsent")["error"]
        .as_str()
        .expect("message")
        .contains("unsent commits"));
}

#[test]
fn memory_review_has_a_receipt_and_quotes_untrusted_origin() {
    let id = "00000000-0000-4000-8000-000000000005";
    assert_eq!(
        sentence(&json!({"ok":true,"id":id})),
        format!("Memory request {id} acknowledged.")
    );
    let text = sentence(
        &json!({"ok":true,"candidate":{"kind":"preference","topic":"theme","id":id,"statement":"blue","citation":{}},
        "origin":{"actor":"owner","client":"x\u{9b}0m","model":"model","prompt":"prompt","audience":"owner"}}),
    );
    assert!(!text.contains('\u{9b}'));
    assert!(text.contains("owner"));
}

#[test]
fn context_verbs_parse_and_render_untrusted_text_on_one_line() {
    for (word, id, extra) in [
        ("context-read", "files.context_read", &[][..]),
        (
            "context-check",
            "files.context_check",
            &["--revision", "7", "--content-id", "digest"][..],
        ),
    ] {
        let mut args = vec![word, "--execution-id", "run", "--entry-id", "entry"];
        args.extend_from_slice(extra);
        let Call::Op(operation, input) = command(&args) else {
            panic!("expected generated verb")
        };
        assert_eq!(operation, id);
        assert_eq!(input["execution_id"], "run");
        assert_eq!(input["entry_id"], "entry");
        if !extra.is_empty() {
            assert_eq!(input["revision"], "7");
            assert_eq!(input["content_id"], "digest");
        }
    }
    let text = sentence(&json!({"ok":true,"excerpt":"x\n\u{1b}[31m\"test\""}));
    assert_eq!(text, r#"Untrusted excerpt: "x\n\u{1b}[31m\"test\"""#);
    assert_eq!(
        sentence(&json!({"ok":true,"allowed":true})),
        "Context access allowed."
    );
}

#[test]
fn editor_puts_twice_and_history_records_two_human_events() {
    let world = World::new();
    let ed = person(&world, "ed", "ed.1", Role::Editor);

    let f1 = write_local(ed.dir.path(), "d1.txt", b"first draft\n");
    let put1 = run_ok(
        &ed.files,
        &[
            "put",
            "--file",
            f1.to_str().expect("utf8"),
            "--drive",
            DRIVE,
            "A/d.txt",
        ],
    );
    assert_eq!(put1["outcome"], "accepted");
    let entry_id = put1["entry_id"].as_str().expect("entry_id").to_owned();
    ed.replica.pull();

    let f2 = write_local(ed.dir.path(), "d2.txt", b"second draft\n");
    let put2 = run_ok(
        &ed.files,
        &[
            "put",
            "--file",
            f2.to_str().expect("utf8"),
            "--drive",
            DRIVE,
            "A/d.txt",
        ],
    );
    assert_eq!(put2["outcome"], "accepted");
    assert_eq!(put2["entry_id"], entry_id);

    let hist = run_ok(&ed.files, &["history", "--entity", &entry_id]);
    let events = hist["events"].as_array().expect("events array");
    assert_eq!(events.len(), 2);
    for item in events {
        assert_eq!(item["event"]["origin_class"], "human");
    }
}

#[test]
fn tool_proposes_reviewer_opens_and_approves_and_missing_reviewer_is_usage_error() {
    let world = World::new();
    let tool = tool_device(&world, "propose");
    let reviewer = person(&world, "r", "r.1", Role::Reviewer);

    let body = b"proposed file contents\n";
    let f = write_local(tool.dir.path(), "p.txt", body);
    let f_str = f.to_str().expect("utf8");

    let proposed = run_ok(
        &tool.files,
        &[
            "put",
            "--file",
            f_str,
            "--drive",
            DRIVE,
            "A/p.txt",
            "--propose",
            "--reviewer",
            "r",
        ],
    );
    assert_eq!(proposed["outcome"], "proposed");
    let proposal_id = proposed["proposal_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .expect("proposal_id")
        .to_owned();

    let listed = run_ok(&reviewer.files, &["proposals"]);
    let proposals = listed["proposals"].as_array().expect("proposals array");
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0]["proposal_id"], proposal_id);

    let opened = run_ok(&reviewer.files, &["proposal", &proposal_id, "--open"]);
    assert_eq!(opened["proposal_id"], proposal_id);
    let opened_files = opened["opened"].as_array().expect("opened array");
    assert_eq!(opened_files.len(), 1);
    let opened_path = opened_files[0]["file"].as_str().expect("opened file path");
    assert_eq!(fs::read(opened_path).expect("read opened bytes"), body);

    let named = format!(
        "{proposal_id}/{}",
        proposed["proposal_revision"].as_str().expect("rev")
    );
    let decided = run_ok(&reviewer.files, &["decide", &named, "--approve"]);
    assert_eq!(decided["outcome"], "accepted");
    let items = decided["items"].as_array().expect("items array");
    assert_eq!(items.len(), 1);
    assert!(items[0]["event_id"].as_str().is_some_and(|s| !s.is_empty()));

    let after = run_ok(&reviewer.files, &["proposals"]);
    assert!(after["proposals"]
        .as_array()
        .expect("proposals array")
        .is_empty());

    let err = run_err(
        &tool.files,
        &[
            "put",
            "--file",
            f_str,
            "--drive",
            DRIVE,
            "A/p2.txt",
            "--propose",
        ],
    );
    assert_eq!(err["code"], "usage");
    assert_eq!(exit_code(&err), 2);
}

/// 116.6's `files move` and `files delete`, now generated from the
/// catalogue: with `--propose` each is one proposal and nothing moves or
/// goes; without it each is applied on the server, the move keeping the
/// entry's id.
#[test]
fn move_and_delete_verbs_propose_with_propose_and_apply_without() {
    let world = World::new();
    let ed = person(&world, "ed", "ed.1", Role::Editor);
    let _reviewer = person(&world, "r", "r.1", Role::Reviewer);
    for name in ["m.txt", "d.txt", "m2.txt", "d2.txt"] {
        let f = write_local(ed.dir.path(), name, name.as_bytes());
        let path = format!("A/{name}");
        let put = run_ok(
            &ed.files,
            &[
                "put",
                "--file",
                f.to_str().expect("utf8"),
                "--drive",
                DRIVE,
                &path,
            ],
        );
        assert_eq!(put["outcome"], "accepted", "{put}");
    }
    let mv = |from: &'static str, to: &'static str| {
        vec![
            "move",
            "--drive",
            DRIVE,
            from,
            "--to-drive",
            DRIVE,
            "--to",
            to,
        ]
    };
    let rm = |at: &'static str| vec!["delete", "--drive", DRIVE, at];
    for mut verb in [mv("A/m.txt", "A/n.txt"), rm("A/d.txt")] {
        verb.extend(["--propose", "--reviewer", "r"]);
        let answer = run_ok(&ed.files, &verb);
        assert_eq!(answer["outcome"], "proposed", "{verb:?}: {answer}");
    }
    assert_eq!(world.server.proposals().len(), 2);
    assert!(live(&world, "m.txt").is_some() && live(&world, "n.txt").is_none());
    assert!(
        live(&world, "d.txt").is_some(),
        "a proposal deleted the file"
    );

    let moved_id = live(&world, "m2.txt").expect("m2.txt").id;
    for verb in [mv("A/m2.txt", "A/n2.txt"), rm("A/d2.txt")] {
        let answer = run_ok(&ed.files, &verb);
        assert_eq!(answer["outcome"], "accepted", "{verb:?}: {answer}");
    }
    assert_eq!(live(&world, "n2.txt").expect("moved").id, moved_id);
    assert!(live(&world, "m2.txt").is_none() && live(&world, "d2.txt").is_none());
}

#[test]
fn mkdir_makes_one_empty_folder_and_answers_the_same_folder_when_it_is_there() {
    let world = World::new();
    let ed = person(&world, "ed", "ed.1", Role::Editor);

    let made = run_ok(&ed.files, &["mkdir", "--drive", DRIVE, "A/Reports"]);
    assert_eq!(made["outcome"], "created", "{made}");
    assert_eq!(made["path"], "A/Reports");
    let id = made["id"].as_str().expect("the new entry's id").to_owned();
    let folder = live(&world, "Reports").expect("made on the server");
    assert_eq!(folder.id, id);
    assert_eq!(folder.kind, keeper_files_api::rows::Kind::Dir);
    assert_eq!(folder.parent_id, world.folder_a);

    // Again, under another case and through `--input`: the same folder,
    // exit 0, and nothing sent.
    ed.replica.pull();
    let commands = world.server.commands();
    let again = run_ok(
        &ed.files,
        &[
            "mkdir",
            "--input",
            r#"{"drive":"notes","path":"A/reports"}"#,
        ],
    );
    assert_eq!(again["outcome"], "already_exists", "{again}");
    assert_eq!(again["id"], id.as_str());
    assert_eq!(again["path"], "A/Reports");
    assert_eq!(world.server.commands(), commands, "nothing was sent");

    // A file holding the name is refused, as is a parent that is not there.
    let f = write_local(ed.dir.path(), "m.txt", b"m");
    let put = run_ok(
        &ed.files,
        &[
            "put",
            "--file",
            f.to_str().expect("utf8"),
            "--drive",
            DRIVE,
            "A/m.txt",
        ],
    );
    assert_eq!(put["outcome"], "accepted", "{put}");
    ed.replica.pull();
    let file = run_err(&ed.files, &["mkdir", "--drive", DRIVE, "A/m.txt"]);
    assert_eq!(file["code"], "not_a_folder", "{file}");
    let orphan = run_err(&ed.files, &["mkdir", "--drive", DRIVE, "Nope/X"]);
    assert_eq!(orphan["code"], "not_found", "{orphan}");
    let named = run_err(&ed.files, &["mkdir", "--drive", DRIVE, "A/../X"]);
    assert_eq!(named["code"], "path_refused", "{named}");
}

/// Sends revision 2 of `proposal_id` on `base` (revision 1) from `device`,
/// the way a proposer revises a proposal the reviewer already opened.
fn revise(device: &Device, base: &Value) {
    let request_id = "01JREV00000000000000000000";
    let params = json!({
        "version": 1,
        "request_id": request_id,
        "context_id": null,
        "payload": {
            "proposal_id": base["proposal_id"],
            "base_revision": base["revision"],
            "change": base["change"],
            "reviewers": base["reviewers"],
            "expires_at_ms": null,
        },
    });
    device
        .replica
        .remote_command("files.propose", request_id, params)
        .expect("revise proposal");
}

fn propose_put(device: &Device, name: &str, extra: &[&str]) -> Value {
    let f = write_local(device.dir.path(), name, name.as_bytes());
    let path = format!("A/{name}");
    let mut verb = vec![
        "put",
        "--file",
        f.to_str().expect("utf8"),
        "--drive",
        DRIVE,
        path.as_str(),
        "--propose",
        "--reviewer",
        "r",
    ];
    verb.extend_from_slice(extra);
    let proposed = run_ok(&device.files, &verb);
    assert_eq!(proposed["outcome"], "proposed");
    proposed
}

fn has_entry(world: &World, name: &str) -> bool {
    world.server.entries().iter().any(|e| e.name == name)
}

#[test]
fn decide_approves_only_the_named_revision_and_refuses_a_superseded_one() {
    let world = World::new();
    let tool = tool_device(&world, "propose");
    let reviewer = person(&world, "r", "r.1", Role::Reviewer);

    let proposed = propose_put(&tool, "rev.txt", &[]);
    let id = proposed["proposal_id"]
        .as_str()
        .expect("proposal_id")
        .to_owned();
    let opened = run_ok(&reviewer.files, &["proposal", &id, "--open"]);
    let reviewed = opened["revisions"][0].clone();
    assert_eq!(reviewed["revision"], "1");

    // The proposer sends revision 2 after the reviewer opened revision 1.
    revise(&tool, &reviewed);

    // An id without a revision is a usage error: the CLI never picks one.
    let bare = run_err(&reviewer.files, &["decide", &id, "--approve"]);
    assert_eq!(bare["code"], "usage");
    assert_eq!(exit_code(&bare), 2);

    // Approving the reviewed, now superseded, revision is refused whole.
    let stale = run_err(
        &reviewer.files,
        &["decide", &format!("{id}/1"), "--approve"],
    );
    assert_eq!(stale["ok"], false);
    assert_eq!(stale["code"], "proposal_stale");
    assert_eq!(exit_code(&stale), 2);
    assert_eq!(stale["items"][0]["proposal_revision"], "1");
    assert!(!has_entry(&world, "rev.txt"), "nothing applied");

    // The revision the reviewer names is the one approved.
    let decided = run_ok(
        &reviewer.files,
        &["decide", &format!("{id}/2"), "--approve"],
    );
    assert_eq!(decided["outcome"], "accepted");
    assert_eq!(decided["items"][0]["proposal_revision"], "2");
    assert!(has_entry(&world, "rev.txt"));
    let states: Vec<(String, String)> = world
        .server
        .proposals()
        .iter()
        .filter(|p| p.proposal_id == id)
        .map(|p| {
            (
                p.revision.clone(),
                json!(p.status).as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert!(states.contains(&("1".to_owned(), "superseded".to_owned())));
    assert!(states.contains(&("2".to_owned(), "approved".to_owned())));
}

#[test]
fn expired_proposal_is_not_listed_and_its_decide_is_refused_stale() {
    let world = World::new();
    let tool = tool_device(&world, "propose");
    let reviewer = person(&world, "r", "r.1", Role::Reviewer);

    // The testkit's clock moves one step per command; learn it from a first proposal.
    let first = propose_put(&tool, "first.txt", &[]);
    let created = world
        .server
        .proposals()
        .iter()
        .find(|p| p.proposal_id == first["proposal_id"].as_str().unwrap_or_default())
        .map(|p| p.created_at_ms)
        .expect("first proposal row");
    // Open when proposed (created + 1 step) and when listed next (created + 2 steps),
    // expired after one more command.
    let expires = (created + 2_500).to_string();
    let expiring = propose_put(&tool, "expiring.txt", &["--expires-at-ms", &expires]);
    let expiring_id = expiring["proposal_id"]
        .as_str()
        .expect("proposal_id")
        .to_owned();

    let listed_ids = |answer: &Value| -> Vec<String> {
        answer["proposals"]
            .as_array()
            .expect("proposals")
            .iter()
            .map(|p| p["proposal_id"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    let before = run_ok(&reviewer.files, &["proposals"]);
    assert!(
        listed_ids(&before).contains(&expiring_id),
        "listed while unexpired"
    );

    let _ = propose_put(&tool, "later.txt", &[]);
    let after = run_ok(&reviewer.files, &["proposals"]);
    let after_ids = listed_ids(&after);
    assert!(
        !after_ids.contains(&expiring_id),
        "an expired inbox row is not listed"
    );
    assert_eq!(after_ids.len(), 2);

    let stale = run_err(
        &reviewer.files,
        &["decide", &format!("{expiring_id}/1"), "--approve"],
    );
    assert_eq!(stale["ok"], false);
    assert_eq!(stale["code"], "proposal_stale");
    assert_eq!(exit_code(&stale), 2);
    assert_eq!(stale["items"][0]["status"], "expired");
    assert!(!has_entry(&world, "expiring.txt"));
}

#[test]
fn tool_apply_unreviewed_acknowledge_preview_and_reverse() {
    let world = World::new();
    let tool = tool_device(&world, "apply");
    let reviewer = person(&world, "r", "r.1", Role::Reviewer);

    let f1 = write_local(tool.dir.path(), "one.txt", b"one\n");
    let f2 = write_local(tool.dir.path(), "two.txt", b"two\n");
    let put1 = run_ok(
        &tool.files,
        &[
            "put",
            "--file",
            f1.to_str().expect("utf8"),
            "--drive",
            DRIVE,
            "A/one.txt",
        ],
    );
    assert_eq!(put1["outcome"], "accepted");
    let put2 = run_ok(
        &tool.files,
        &[
            "put",
            "--file",
            f2.to_str().expect("utf8"),
            "--drive",
            DRIVE,
            "A/two.txt",
        ],
    );
    assert_eq!(put2["outcome"], "accepted");

    let unrev = run_ok(&reviewer.files, &["unreviewed"]);
    let events = unrev["events"].as_array().expect("unreviewed events");
    assert_eq!(events.len(), 2);
    let first = events[0]["event"]["id"]
        .as_str()
        .expect("first id")
        .to_owned();
    let second = events[1]["event"]["id"]
        .as_str()
        .expect("second id")
        .to_owned();

    let ack = run_ok(&reviewer.files, &["acknowledge", &first]);
    assert_eq!(ack["outcome"], "accepted");
    assert_eq!(ack["targets"], json!([first]));

    let preview = run_ok(&reviewer.files, &["preview-reversal", &second]);
    assert_eq!(preview["target_event_id"], second);
    assert_eq!(preview["status"], "ready");

    let reversed = run_ok(&reviewer.files, &["reverse", &second]);
    assert_eq!(reversed["outcome"], "accepted");
    assert!(reversed["event_id"].as_str().is_some_and(|s| !s.is_empty()));

    let unrev_after = run_ok(&reviewer.files, &["unreviewed"]);
    assert!(unrev_after["events"]
        .as_array()
        .expect("unreviewed events")
        .is_empty());

    let dup_err = run_err(&reviewer.files, &["acknowledge", &first]);
    assert_eq!(dup_err["code"], "invalid_change");
    assert_eq!(exit_code(&dup_err), 2);
}

#[test]
fn change_set_decide_accepts_three_and_rejects_stale_replace() {
    let world = World::new();
    let ed = person(&world, "ed", "ed.1", Role::Editor);
    let tool = tool_device(&world, "propose");
    let reviewer = person(&world, "r", "r.1", Role::Reviewer);
    let change_set = "01J00000000000000000000001";

    let existing_v1 = write_local(ed.dir.path(), "existing-v1.txt", b"v1\n");
    let seed = run_ok(
        &ed.files,
        &[
            "put",
            "--file",
            existing_v1.to_str().expect("utf8"),
            "--drive",
            DRIVE,
            "A/existing.txt",
        ],
    );
    assert_eq!(seed["outcome"], "accepted");
    tool.replica.pull();
    ed.replica.pull();

    for (local_name, remote_path, body) in [
        ("c1.txt", "A/c1.txt", b"c1\n".as_slice()),
        ("c2.txt", "A/c2.txt", b"c2\n".as_slice()),
        ("c3.txt", "A/c3.txt", b"c3\n".as_slice()),
    ] {
        let f = write_local(tool.dir.path(), local_name, body);
        let res = run_ok(
            &tool.files,
            &[
                "put",
                "--file",
                f.to_str().expect("utf8"),
                "--drive",
                DRIVE,
                remote_path,
                "--propose",
                "--reviewer",
                "r",
                "--change-set",
                change_set,
            ],
        );
        assert_eq!(res["outcome"], "proposed");
    }

    let tool_replace = write_local(tool.dir.path(), "existing-tool.txt", b"tool v2\n");
    let stale_prop = run_ok(
        &tool.files,
        &[
            "put",
            "--file",
            tool_replace.to_str().expect("utf8"),
            "--drive",
            DRIVE,
            "A/existing.txt",
            "--propose",
            "--reviewer",
            "r",
            "--change-set",
            change_set,
        ],
    );
    assert_eq!(stale_prop["outcome"], "proposed");

    let ed_replace = write_local(ed.dir.path(), "existing-ed.txt", b"editor v2\n");
    let direct = run_ok(
        &ed.files,
        &[
            "put",
            "--file",
            ed_replace.to_str().expect("utf8"),
            "--drive",
            DRIVE,
            "A/existing.txt",
        ],
    );
    assert_eq!(direct["outcome"], "accepted");

    // A proposal outside the change set stays open through the set's decision.
    let outside = write_local(tool.dir.path(), "outside.txt", b"outside\n");
    let outside_prop = run_ok(
        &tool.files,
        &[
            "put",
            "--file",
            outside.to_str().expect("utf8"),
            "--drive",
            DRIVE,
            "A/outside.txt",
            "--propose",
            "--reviewer",
            "r",
        ],
    );
    assert_eq!(outside_prop["outcome"], "proposed");

    let listed = run_ok(&reviewer.files, &["proposals", "--change-set", change_set]);
    assert_eq!(listed["proposals"].as_array().expect("proposals").len(), 4);

    let decided = run_ok(
        &reviewer.files,
        &["decide", "--change-set", change_set, "--approve"],
    );
    assert_eq!(decided["outcome"], "accepted");
    let items = decided["items"].as_array().expect("items array");
    assert_eq!(items.len(), 4);
    let accepted_count = items
        .iter()
        .filter(|item| item["outcome"] == "accepted")
        .count();
    let stale_count = items
        .iter()
        .filter(|item| item["outcome"] == "rejected" && item["code"] == "proposal_stale")
        .count();
    assert_eq!(accepted_count, 3);
    assert_eq!(stale_count, 1);

    let hist = run_ok(&reviewer.files, &["history", "--change-set", change_set]);
    assert_eq!(hist["events"].as_array().expect("events array").len(), 3);
    let still_open = run_ok(&reviewer.files, &["proposals"]);
    let open = still_open["proposals"].as_array().expect("proposals");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["proposal_id"], outside_prop["proposal_id"]);
}

#[test]
fn batch_acknowledge_records_three_reviews_in_one_event() {
    let world = World::new();
    let tool = tool_device(&world, "apply");
    let reviewer = person(&world, "r", "r.1", Role::Reviewer);

    for (local_name, remote_path, body) in [
        ("b1.txt", "A/b1.txt", b"b1\n".as_slice()),
        ("b2.txt", "A/b2.txt", b"b2\n".as_slice()),
        ("b3.txt", "A/b3.txt", b"b3\n".as_slice()),
    ] {
        let f = write_local(tool.dir.path(), local_name, body);
        let put = run_ok(
            &tool.files,
            &[
                "put",
                "--file",
                f.to_str().expect("utf8"),
                "--drive",
                DRIVE,
                remote_path,
            ],
        );
        assert_eq!(put["outcome"], "accepted");
    }

    let unrev = run_ok(&reviewer.files, &["unreviewed"]);
    let events = unrev["events"].as_array().expect("unreviewed events");
    assert_eq!(events.len(), 3);
    let id1 = events[0]["event"]["id"].as_str().expect("id1").to_owned();
    let id2 = events[1]["event"]["id"].as_str().expect("id2").to_owned();
    let id3 = events[2]["event"]["id"].as_str().expect("id3").to_owned();

    let ack = run_ok(&reviewer.files, &["acknowledge", &id1, &id2, &id3]);
    assert_eq!(ack["outcome"], "accepted");
    let targets = ack["targets"].as_array().expect("targets array");
    assert_eq!(targets.len(), 3);
    assert_eq!(ack["targets"], json!([id1, id2, id3]));
    let ack_event_id = ack["event_id"].as_str().expect("ack event_id");

    let reviews = world.server.reviews();
    assert_eq!(reviews.len(), 3);
    for review in &reviews {
        assert_eq!(review.created_event_id, ack_event_id);
    }
}

/// `ls` with no drive names the domain's read-only roots (118.4): one per
/// drive while the record is not `open`, with the reason and the freshness
/// Rust decided; none for an `open` domain; and none — with nothing asked of
/// the server — for a replica that holds no drive, as a person outside the
/// domain's has none (AC9).
#[test]
fn ls_without_a_drive_lists_the_read_only_roots_and_none_outside_the_domain() {
    use keeper_files::readonly::{drive_label, FreshnessState, Writes, SHADOW_REASON};
    let world = World::new();
    world.server.set_freshness(json!({
        "last_commit_time_ms": 1_700_000_000_000_i64,
        "last_run": null,
    }));
    let member = person(&world, "ana", "ana.1", Role::Editor);

    let answer = run_ok(&member.files, &["ls", "--files-writes", "shadow"]);
    let roots = answer["read_only_roots"].as_array().expect("roots");
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0]["drive"], DRIVE);
    assert_eq!(
        roots[0]["label"],
        drive_label(DOMAIN, DRIVE, Some(Writes::Shadow))
    );
    assert_eq!(roots[0]["write"]["writable"], false);
    assert_eq!(roots[0]["write"]["reason"], SHADOW_REASON);
    assert_eq!(roots[0]["freshness"]["asOfMs"], 1_700_000_000_000_i64);
    assert_eq!(
        roots[0]["freshness"]["state"],
        serde_json::to_value(FreshnessState::Never).expect("state")
    );

    let open = run_ok(&member.files, &["ls", "--files-writes", "open"]);
    assert_eq!(open["read_only_roots"], json!([]));

    // A replica that holds no drive of the domain: no root, and no read of
    // the domain's freshness is made.
    let elsewhere = FilesServer::new(DOMAIN);
    let outsider_replica = FilesReplica::new(Arc::clone(&elsewhere), "eve", "eve.1", Role::Editor);
    let outsider = open_device(&world, outsider_replica, "eve", "eve.1");
    let before = outsider.replica.requests();
    let none = run_ok(&outsider.files, &["ls", "--files-writes", "shadow"]);
    assert_eq!(none["read_only_roots"], json!([]));
    assert_eq!(outsider.replica.requests(), before);

    let refused = run_err(&member.files, &["ls", "Docs"]);
    assert_eq!(refused["code"], "usage");
}

/// 119.1-AC11 (and AC1/AC13's `ls --json`) through the verbs: a folder,
/// `materialize`, and `release` under each mode — none stored, `off`,
/// `manual`, `scheduled` and a setting a newer build wrote — with an
/// injected clock; a release of a file that is not here is done (exit 0).
#[test]
fn release_verbs_follow_each_mode_and_ls_carries_the_local_state() {
    use std::sync::atomic::{AtomicI64, Ordering};
    const T0: i64 = 1_800_000_000_000;
    let world = World::new();
    let body = b"release me".to_vec();
    let cid = world.store.seed(&body);
    world.server.create_file(
        "owner",
        &world.folder_a,
        "a.md",
        &cid,
        u64::try_from(body.len()).expect("size"),
    );
    let Device {
        replica,
        files,
        dir: state_dir,
    } = person(&world, "ana", "ana.1", Role::Editor);
    replica.pull();
    let now = Arc::new(AtomicI64::new(T0));
    let clock = Arc::clone(&now);
    let files = files.with_probes(keeper_files::local::Probes {
        clock: Arc::new(move || clock.load(Ordering::SeqCst)),
        open: Arc::new(|_| keeper_files::local::OpenFileState::Closed),
        ..keeper_files::local::Probes::default()
    });
    // The drive's folder: outside keeper's own state, which refuses it.
    let refused = run_err(
        &files,
        &[
            "folder",
            "--drive",
            DRIVE,
            state_dir.path().join("in").to_str().expect("utf-8"),
        ],
    );
    assert_eq!(refused["code"], "path_refused");
    let folder_dir = TempDir::new().expect("folder");
    let folder = folder_dir.path().join("drive-folder");
    let folder_arg = folder.to_str().expect("utf-8");
    run_ok(&files, &["folder", "--drive", DRIVE, folder_arg]);
    let here = folder.join("A").join("a.md");
    let late = T0 + 3 * i64::try_from(keeper_files::local::DEFAULT_RELEASE_TTL_MS).expect("ttl");
    let fetch = |files: &Files| {
        now.store(T0, Ordering::SeqCst);
        run_ok(files, &["materialize", "--drive", DRIVE, "A/a.md"]);
        assert_eq!(fs::read(&here).expect("materialized"), body);
        now.store(late, Ordering::SeqCst);
    };

    // `ls --json`: the manifest's size and content id, the state here, the
    // node and tags keys, and the folder's collection.
    let listed = run_ok(&files, &["ls", "--drive", DRIVE, "A"]);
    assert_eq!(listed["entries"][0]["content_id"], json!(cid));
    assert_eq!(listed["entries"][0]["local"]["state"]["kind"], "virtual");
    assert_eq!(listed["entries"][0]["tags"], json!([]));
    assert!(listed
        .as_object()
        .expect("answer")
        .contains_key("collection"));

    // A file that is not here: nothing to release, and done.
    let noop = run_ok(&files, &["dehydrate", "--drive", DRIVE, "A/a.md"]);
    assert_eq!(noop["released"], false);
    assert_eq!(noop["refusal"]["refusal"], "alreadyVirtual");

    // None stored: a request releases what is due.
    fetch(&files);
    let none = run_ok(&files, &["release"]);
    assert_eq!(
        none["release"][0]["released"],
        json!(["A/a.md"]),
        "release report: {}",
        none["release"][0]
    );
    assert!(!here.exists());

    // `off`: nothing, by the pass or by one file's release.
    fetch(&files);
    run_ok(&files, &["release-mode", "--drive", DRIVE, "--mode", "off"]);
    let off = run_ok(&files, &["release"]);
    assert_eq!(off["release"][0]["declined"], "off");
    let refused = run_err(&files, &["dehydrate", "--drive", DRIVE, "A/a.md"]);
    assert_eq!(refused["code"], "declined");
    assert_eq!(exit_code(&refused), EXIT_FAILURE);
    assert!(here.exists());

    // `manual`: a request releases.
    run_ok(
        &files,
        &["release-mode", "--drive", DRIVE, "--mode", "manual"],
    );
    let manual = run_ok(&files, &["release"]);
    assert_eq!(
        manual["release"][0]["released"],
        json!(["A/a.md"]),
        "release report: {}",
        manual["release"][0]
    );

    // What a drive has to check since the computer stopped: here nothing, whatever is chosen.
    let nothing = json!({ "ok": true, "drive": DRIVE, "chosen": 0, "held": null });
    assert_eq!(run_ok(&files, &["check", "--drive", DRIVE]), nothing);
    // It does not say that there is nothing: what it may not show, it does not know of.
    let told = held_lines(&nothing);
    assert!(told.starts_with("Nothing to check that this command may show.\n"));
    assert!(told.ends_with(HELD_ELSEWHERE), "{told}");
    for choose in ["theirs", "mine", "read"] {
        let args = ["check", "--drive", DRIVE, "--choose", choose];
        assert_eq!(run_ok(&files, &args), nothing);
    }
    let args = [
        "check", "--drive", DRIVE, "--path", "A/a.md", "--choose", "mine",
    ];
    assert_eq!(run_ok(&files, &args), nothing);

    // `scheduled`: a request releases too; a bad slot is refused.
    fetch(&files);
    let bad = run_err(
        &files,
        &[
            "release-mode",
            "--drive",
            DRIVE,
            "--mode",
            "scheduled",
            "--slot",
            "25:00",
        ],
    );
    assert_eq!(bad["code"], "row");
    run_ok(
        &files,
        &[
            "release-mode",
            "--drive",
            DRIVE,
            "--mode",
            "scheduled",
            "--slot",
            "03:00",
        ],
    );
    let scheduled = run_ok(&files, &["release"]);
    assert_eq!(
        scheduled["release"][0]["released"],
        json!(["A/a.md"]),
        "release report: {}",
        scheduled["release"][0]
    );

    // A setting a newer build wrote: declined, with its sentence.
    fetch(&files);
    files
        .local_store()
        .set_release_setting(DRIVE, Some(r#"{"v":2,"mode":"manual"}"#))
        .expect("newer setting");
    let newer = run_ok(&files, &["release"]);
    assert_eq!(newer["release"][0]["declined"], "unreadable");
    assert!(newer["release"][0]["sentence"].is_string());
    assert!(here.exists());
}

/// 119.1 M1: real CLI reads (`get` and repeated `materialize`) advance `last_used_ms`
/// and postpone release past the original TTL window.
#[test]
fn cli_reads_advance_last_used_ms_and_postpone_release() {
    use std::sync::atomic::{AtomicI64, Ordering};
    const T0: i64 = 1_800_000_000_000;
    let ttl = i64::try_from(keeper_files::local::DEFAULT_RELEASE_TTL_MS).expect("ttl");
    let world = World::new();
    let body = b"read keeps me warm".to_vec();
    let cid = world.store.seed(&body);
    world.server.create_file(
        "owner",
        &world.folder_a,
        "a.md",
        &cid,
        u64::try_from(body.len()).expect("size"),
    );
    // `_dir`: the files state it reads from has to stay.
    let Device {
        replica,
        files,
        dir: _dir,
    } = person(&world, "ana", "ana.1", Role::Editor);
    replica.pull();
    let now = Arc::new(AtomicI64::new(T0));
    let clock = Arc::clone(&now);
    let files = files.with_probes(keeper_files::local::Probes {
        clock: Arc::new(move || clock.load(Ordering::SeqCst)),
        open: Arc::new(|_| keeper_files::local::OpenFileState::Closed),
        ..keeper_files::local::Probes::default()
    });
    let folder_dir = TempDir::new().expect("folder");
    let folder = folder_dir.path().join("drive-folder");
    run_ok(
        &files,
        &["folder", "--drive", DRIVE, folder.to_str().expect("utf-8")],
    );
    let here = folder.join("A").join("a.md");

    for verb in ["get", "materialize"] {
        now.store(T0, Ordering::SeqCst);
        run_ok(&files, &["materialize", "--drive", DRIVE, "A/a.md"]);
        assert_eq!(fs::read(&here).expect("materialized"), body);

        let use_time = T0 + ttl / 2;
        now.store(use_time, Ordering::SeqCst);
        run_ok(&files, &[verb, "--drive", DRIVE, "A/a.md"]);

        now.store(T0 + ttl + 1, Ordering::SeqCst);
        let kept = run_ok(&files, &["release"]);
        assert_eq!(
            kept["release"][0]["released"],
            json!([]),
            "{verb} should postpone release past T0 + ttl: {}",
            kept["release"][0]
        );
        assert!(here.exists(), "{verb} should keep materialized file");

        now.store(use_time + ttl + 1, Ordering::SeqCst);
        let released = run_ok(&files, &["release"]);
        assert_eq!(
            released["release"][0]["released"],
            json!(["A/a.md"]),
            "{verb} should allow release after use_time + ttl: {}",
            released["release"][0]
        );
        assert!(!here.exists(), "{verb} file should be released");
    }
}

/// A personal domain as 121.2 leaves it: the reserved logs drive, with an
/// event on a logs page, beside drive `main` holding `hello.md`. Returns
/// the domain's own person and `hello.md`'s bytes.
fn personal_domain(world: &World) -> (Caller, Vec<u8>) {
    world.server.set_role("me", Role::Owner);
    let me = Caller::Person {
        actor_id: "me".to_owned(),
        role: Role::Owner,
        domain_person: true,
    };
    let logs = world
        .server
        .admin_create_drive(keeper_files_api::RESERVED_DRIVE);
    let bundle = b"a log bundle".to_vec();
    let bundle_id = world.store.seed(&bundle);
    world
        .server
        .apply(
            &me,
            "me.0",
            "files.put",
            json!({
                "version": 1,
                "request_id": "01JZZZZZZZZZZZZZZZZZZZZZ01",
                "context_id": null,
                "payload": { "operation": {
                    "op": "create",
                    "id": "01JZZZZZZZZZZZZZZZZZZZZZ02",
                    "kind": "file",
                    "parent_id": logs,
                    "name": "bundle.tar",
                    "content_id": bundle_id,
                    "size": bundle.len(),
                }},
            }),
        )
        .expect("the domain's person writes the logs drive");
    assert!(
        world
            .server
            .events()
            .iter()
            .any(|(event, _)| keeper_files_api::ids::is_logs_page(&event.page_key)),
        "the logs drive's event sits on a logs page"
    );
    let main = world.server.create_drive("me", "main");
    let body = b"main's own file".to_vec();
    let cid = world.store.seed(&body);
    world.server.create_file(
        "me",
        &main,
        "hello.md",
        &cid,
        u64::try_from(body.len()).expect("size"),
    );
    (me, body)
}

/// Finding F2: in a domain holding `.keeper-logs`, which sorts before
/// `main`, a fresh state's first `ls --drive main` and `get` answered
/// `not found: drive main` — `settle` stopped at the round that pulled the
/// logs drive, before `main`'s. They find `main` on the first run.
#[test]
fn first_run_on_a_fresh_state_finds_every_drive_beside_the_logs_drive() {
    let world = World::new();
    let (me, body) = personal_domain(&world);
    let device = fresh_device(&world, me, "me.1");

    settle(
        &device.replica.source(DOMAIN),
        &device.files,
        Duration::from_secs(5),
    );

    let listed = answer(&device.files, &command(&["ls", "--drive", "main"]))
        .unwrap_or_else(|refused| panic!("first ls --drive main: {refused}"));
    assert_eq!(listed["entries"][0]["name"], "hello.md", "{listed}");
    let out = device.dir.path().join("hello.out");
    answer(
        &device.files,
        &command(&[
            "get",
            "--drive",
            "main",
            "hello.md",
            "--out",
            out.to_str().expect("utf-8"),
        ]),
    )
    .unwrap_or_else(|refused| panic!("first get --drive main hello.md: {refused}"));
    assert_eq!(fs::read(&out).expect("got"), body);
}

/// D-94: the verbs run on files whose drive for logs is not there, so none of them brings a log out, by
/// its drive's name or by its own id, though this is the person's own domain.
#[test]
fn no_verb_reaches_the_logs_drive() {
    let world = World::new();
    let (me, _) = personal_domain(&world);
    let device = fresh_device(&world, me, "me.1");
    let source = device.replica.source(DOMAIN);
    settle(&source, &device.files, Duration::from_secs(5));
    let state = tempfile::tempdir().expect("a state");
    let files = super::files_over(
        "http://stand-in",
        &source,
        None,
        &Layout::under(state.path()),
        state.path(),
        None,
    )
    .expect("opens");
    let elsewhere = tempfile::tempdir().expect("a folder");
    let out = elsewhere.path().join("out");
    let out = out.to_str().expect("utf-8");
    let logs = keeper_files_api::RESERVED_DRIVE;
    for asked in [
        &["folder", "--drive", logs, out][..],
        &["materialize", "--drive", logs, "bundle.tar"],
        &["pin", "--drive", logs, "bundle.tar"],
        &["ls", "--drive", logs],
        &["get", "--drive", logs, "bundle.tar", "--out", out],
        &["get", "--entry", "01JZZZZZZZZZZZZZZZZZZZZZ02", "--out", out],
    ] {
        let refused = answer(&files, &command(asked)).expect_err(asked[0]);
        assert_eq!(refused["code"], "not_found", "{asked:?}: {refused}");
    }
    assert!(!std::path::Path::new(out).exists());
    answer(&files, &command(&["folder", "--drive", "main", out])).expect("any other drive");
}

/// A member who does not read the logs drive: the server revokes its unit,
/// which is never pulled. `settle` takes the revoked unit as settled, so it
/// neither waits out its limit for it nor stops before `main` arrives.
#[test]
fn settle_takes_a_revoked_drive_as_settled_and_still_waits_for_the_rest() {
    let world = World::new();
    personal_domain(&world);
    let ed = Caller::Person {
        actor_id: "ed".to_owned(),
        role: Role::Editor,
        domain_person: false,
    };
    let device = fresh_device(&world, ed, "ed.1");
    device.replica.revoke(keeper_ports::Unit::of(
        keeper_files::DRIVE_VARIABLE,
        &keeper_files_api::ids::drive_key(DOMAIN, keeper_files_api::RESERVED_DRIVE),
    ));

    let limit = Duration::from_secs(5);
    let started = std::time::Instant::now();
    settle(&device.replica.source(DOMAIN), &device.files, limit);
    let took = started.elapsed();

    assert!(
        took < limit / 5,
        "settle waited {took:?} of its {limit:?} for a revoked drive"
    );
    let listed = answer(&device.files, &command(&["ls", "--drive", "main"]))
        .unwrap_or_else(|refused| panic!("first ls --drive main: {refused}"));
    assert_eq!(listed["entries"][0]["name"], "hello.md", "{listed}");
}

/// `files ls --json` carries each file's `facts` (122.6-AC1): each family's
/// keys from the replica's `files_facts`, the outside-content mark the
/// entry's own, and no `facts` member for a file with nothing to extract.
#[test]
fn ls_json_carries_each_files_facts() {
    use keeper_files_api::facts::{Attempt, Catalogue};

    let world = World::new();
    let pdf = world.store.seed(b"%PDF-1.7 fixture");
    let txt = world.store.seed(b"plain text\n");
    world
        .server
        .create_file("owner", &world.folder_a, "doc.pdf", &pdf, 16);
    world
        .server
        .create_file("owner", &world.folder_a, "note.txt", &txt, 11);
    let attempt = Attempt {
        job_id: "01J00000000000000000000J01".to_owned(),
        attempt_id: "01J00000000000000000000A01".to_owned(),
    };
    let catalogue = Catalogue::contract().expect("data file");
    world
        .server
        .record_facts(
            catalogue,
            Some(&attempt),
            &json!({
                "version": 1,
                "request_id": "01JR0000000000000000000001",
                "context_id": null,
                "payload": {
                    "job_id": attempt.job_id,
                    "attempt_id": attempt.attempt_id,
                    "upserts": [
                        {"content_id": pdf, "extractor": "pdf", "extractor_version": 1,
                         "media_type": "application/pdf", "status": "extracted",
                         "facts": {"page_count": 3, "title": "Plan", "author": "Ana"},
                         "bytes_read": 16},
                        {"content_id": txt, "extractor": "sniff", "extractor_version": 1,
                         "media_type": "text/plain", "status": "not_extracted",
                         "reason": "unsupported_type", "bytes_read": 11},
                    ],
                    "deletes": [],
                },
            }),
        )
        .expect("recorded");

    let device = person(&world, "ana", "ana.1", Role::Reader);
    device.replica.pull();
    let listed = run_ok(&device.files, &["ls", "--drive", DRIVE, "A"]);
    let by_name = |name: &str| {
        listed["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .find(|entry| entry["name"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("no {name} in {listed}"))
    };
    assert_eq!(
        by_name("doc.pdf")["facts"],
        json!({
            "outside_content": false,
            "sets": [{
                "extractor": "pdf",
                "version": 1,
                "values": {"page_count": 3, "title": "Plan", "author": "Ana"},
            }],
        })
    );
    assert!(by_name("note.txt").get("facts").is_none(), "{listed}");
}

/// The answer of `verb` as the module answers a call: its own fields beside
/// the domain, the flush and the round.
fn called(files: &Files, verb: &[&str]) -> Value {
    let Call::Op(id, input) = command(verb) else {
        panic!("{verb:?} is not a generated verb");
    };
    keeper_files::module::call(files, |files| {
        keeper_files::module::answer(files, &id, input)
    })
    .expect("the module answers")
}

/// `value` reads back through `T` (unknown fields refused) to the same JSON.
fn mirrors<T: serde::de::DeserializeOwned + serde::Serialize>(value: &Value) {
    let read: T = serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{e}: {value}"));
    assert_eq!(&serde_json::to_value(read).expect("json"), value);
}

/// 123.7 (files-read): the catalogue's answer schemas are the module's
/// answers. Each operation's real answer — the drives, a folder, the
/// read-only roots, a fetched file with its copy, a direct put and a
/// proposed one — reads back through its `*Answer` (unknown fields refused)
/// to the same JSON.
#[test]
fn the_answer_schemas_are_the_module_s_answers() {
    use keeper_files_api::catalogue::{
        CompareAnswer, DecideAnswer, DrivesAnswer, EventsAnswer, GetAnswer, LsAnswer, MkdirAnswer,
        ProposalAnswer, ProposalsAnswer, ProposedAnswer, PutOrProposedAnswer, RestoreAnswer,
        VersionsAnswer,
    };

    let world = World::new();
    let ed = person(&world, "ed", "ed.1", Role::Editor);
    let local = write_local(ed.dir.path(), "m.txt", b"mirrored\n");
    let put = called(
        &ed.files,
        &[
            "put",
            "--file",
            local.to_str().expect("utf8"),
            "--drive",
            DRIVE,
            "A/m.txt",
        ],
    );
    assert_eq!(put["outcome"], "accepted", "{put}");
    mirrors::<PutOrProposedAnswer>(&put);
    ed.replica.pull();

    mirrors::<DrivesAnswer>(&called(&ed.files, &["drives"]));
    let folder = called(&ed.files, &["ls", "--drive", DRIVE, "A"]);
    assert!(folder["entries"].is_array(), "{folder}");
    mirrors::<LsAnswer>(&folder);
    let made = called(&ed.files, &["mkdir", "--drive", DRIVE, "A/Made"]);
    assert_eq!(made["outcome"], "created", "{made}");
    mirrors::<MkdirAnswer>(&made);
    let roots = called(&ed.files, &["ls"]);
    assert!(roots["read_only_roots"].is_array(), "{roots}");
    mirrors::<LsAnswer>(&roots);
    let out = ed.dir.path().join("copy.txt");
    let got = called(
        &ed.files,
        &[
            "get",
            "--drive",
            DRIVE,
            "A/m.txt",
            "--out",
            out.to_str().expect("utf8"),
        ],
    );
    assert_eq!(fs::read(&out).expect("the copy"), b"mirrored\n");
    mirrors::<GetAnswer>(&got);

    let tool = tool_device(&world, "propose");
    let proposal = write_local(tool.dir.path(), "q.txt", b"proposed\n");
    let proposed = called(
        &tool.files,
        &[
            "put",
            "--file",
            proposal.to_str().expect("utf8"),
            "--drive",
            DRIVE,
            "A/q.txt",
            "--propose",
            "--reviewer",
            "r",
        ],
    );
    assert_eq!(proposed["outcome"], "proposed", "{proposed}");
    mirrors::<PutOrProposedAnswer>(&proposed);

    // 123.7 (files-propose): the review operations' answers.
    let reviewer = person(&world, "r", "r.1", Role::Reviewer);
    let id = proposed["proposal_id"].as_str().expect("proposal_id");
    mirrors::<ProposalsAnswer>(&called(&reviewer.files, &["proposals"]));
    mirrors::<ProposalAnswer>(&called(&reviewer.files, &["proposal", id, "--open"]));
    let named = format!(
        "{id}/{}",
        proposed["proposal_revision"].as_str().expect("rev")
    );
    let decided = called(&reviewer.files, &["decide", &named, "--approve"]);
    assert_eq!(decided["outcome"], "accepted", "{decided}");
    mirrors::<DecideAnswer>(&decided);
    mirrors::<EventsAnswer>(&called(&ed.files, &["history"]));
    // A file's versions (graph-modules E09), by the path the person types.
    let own = write_local(ed.dir.path(), "own.txt", b"one\n");
    let at = ["--drive", DRIVE, "A/own.txt"];
    let put = |body: &[u8]| {
        fs::write(&own, body).expect("write");
        let file = own.to_str().expect("utf8");
        called(&ed.files, &[&["put", "--file", file], &at[..]].concat())
    };
    put(b"one\n");
    put(b"two\n");
    let list = called(&ed.files, &[&["versions"], &at[..]].concat());
    mirrors::<VersionsAnswer>(&list);
    assert_eq!(list["newest"], "2", "{list}");
    let two = ["--from", "1", "--to", "2"];
    let compared = called(&ed.files, &[&["compare"], &at[..], &two[..]].concat());
    mirrors::<CompareAnswer>(&compared);
    assert_eq!(compared["text"]["added"], 1, "{compared}");
    let older = called(
        &ed.files,
        &[&["get"], &at[..], &["--revision", "1"]].concat(),
    );
    mirrors::<GetAnswer>(&older);
    assert_eq!(older["version"]["revision"], "1", "{older}");
    let first = ["--revision", "1", "--over", "2"];
    let restored = called(&ed.files, &[&["restore"], &at[..], &first[..]].concat());
    mirrors::<RestoreAnswer>(&restored);
    assert_eq!(restored["outcome"], "restored", "{restored}");
    mirrors::<EventsAnswer>(&called(&reviewer.files, &["unreviewed"]));
    let again = write_local(tool.dir.path(), "q2.txt", b"again\n");
    let proposed = called(
        &tool.files,
        &[
            "propose",
            "--file",
            again.to_str().expect("utf8"),
            "--drive",
            DRIVE,
            "A/q2.txt",
            "--reviewer",
            "r",
        ],
    );
    mirrors::<ProposedAnswer>(&proposed);
}

/// 123.7 fix: a generated verb's failure prints what the hand-written verbs
/// printed for the same error — its code, its sentence and its structured
/// `detail` (a server refusal's detail, 119.1's local refusal and declined
/// release) — byte for byte.
#[test]
fn a_generated_verb_s_failure_keeps_its_structured_detail() {
    use keeper_files::FilesError;
    use keeper_files_api::local::{Declined, LocalRefusal};
    use keeper_files_api::refusal::Code;

    let errors = [
        FilesError::Refused {
            code: Code::Forbidden,
            detail: Some(json!({"grant": "viewer", "needed": "editor"})),
        },
        FilesError::Local(LocalRefusal::Modified {
            path: "A/m.txt".to_owned(),
        }),
        FilesError::Declined(Declined::Manual),
        FilesError::NotFound("A/none.txt".to_owned()),
    ];
    for error in &errors {
        let generated = shaped(Err(keeper_files::module::op_error(error)));
        assert_eq!(
            generated,
            keeper_files::module::failure_answer(error),
            "{error}"
        );
    }
    let refused = shaped(Err(keeper_files::module::op_error(&errors[0])));
    assert_eq!(refused["detail"]["needed"], "editor", "{refused}");
    assert_eq!(exit_code(&refused), 2, "{refused}");
}

/// 123.7 (files-propose): the generated `history`'s author filter is
/// `--author` (`--actor` names the person, before the verb), and 116.6's
/// `history --actor <id>` after the verb still filters by author.
#[test]
fn history_filters_by_author_under_both_spellings() {
    for flag in ["--author", "--actor"] {
        let Call::Op(id, input) = command(&["history", flag, "bob"]) else {
            panic!("history is generated");
        };
        assert_eq!(id, "files.history");
        assert_eq!(input["actor"], "bob", "{flag}: {input}");
    }
}

/// keeper-cli's list served over a real socket against the files server:
/// the domain held by its owner `o` (the device's person, alone in the
/// domain's directory), its write mode switchable.
struct Socket {
    world: Arc<World>,
    owner: Device,
    state: TempDir,
    _module_dir: TempDir,
    host: Arc<keeper_graph::wire_host::GraphWireHost>,
    local: keeper_runtime::LocalDispatcher,
    mode: Arc<std::sync::Mutex<keeper_runtime_api::WriteMode>>,
    server: keeper_wire::Server,
    client: keeper_wire_api::client::Client,
}

impl Socket {
    async fn start() -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        use std::sync::Mutex;

        use keeper_files::module::FilesBinding;
        use keeper_graph::wire_host::{GraphWireHost, HeldDomain};
        use keeper_ports::Source;
        use keeper_runtime_api::{DomainRef, Listener, WirePolicy, WriteMode};
        use keeper_testkit::scripted::Scripted;
        use keeper_wire::{Hooks, Limits, Server};
        use keeper_wire_api::client::Client;
        use keeper_wire_api::DataLock;

        let world = Arc::new(World::new());
        world.server.set_role("o", Role::Owner);
        let owner = person(&world, "o", "o.1", Role::Owner);
        let state = TempDir::new().expect("state");
        fs::set_permissions(state.path(), fs::Permissions::from_mode(0o700)).expect("0700");
        let scripted = Arc::new(Scripted::new(Arc::clone(&owner.replica) as Arc<dyn Replica>));
        scripted.set_granted(&[DOMAIN]);
        let Value::Object(me) = json!({"id": "o"}) else {
            unreachable!()
        };
        scripted.set_rows("SELECT id FROM actors", vec![me]);
        let held = HeldDomain {
            domain: DomainRef::new(SERVER_URL, DOMAIN),
            source: Source {
                database: DOMAIN.to_owned(),
                replica: scripted,
                actor: "o".to_owned(),
                client: "o.1".to_owned(),
            },
        };
        let mode = Arc::new(Mutex::new(WriteMode::Refuse));
        let policy = {
            let mode = Arc::clone(&mode);
            move || WirePolicy {
                listener: Listener::App,
                domains: vec![DomainRef::new(SERVER_URL, DOMAIN)],
                group_domains: Vec::new(),
                writes: *mode.lock().expect("mode"),
                surfaces: false,
                web: false,
            }
        };
        let module_dir = TempDir::new().expect("module state");
        let opener = {
            let world = Arc::clone(&world);
            let replica = Arc::clone(&owner.replica);
            let dir = module_dir.path().to_path_buf();
            Arc::new(move || Ok(files_over(&world, &replica, &dir))) as keeper_files::module::Opener
        };
        let door = keeper_files::module::FilesModule::new(vec![FilesBinding {
            server: SERVER_URL.to_owned(),
            domain: DOMAIN.to_owned(),
            open: Arc::clone(&opener),
        }])
        .door(None);
        let host = Arc::new(
            GraphWireHost::new(
                policy,
                vec![held],
                |_: &DomainRef| Ok(()),
                state.path().to_path_buf(),
                Arc::new(keeper_runtime::system_now_ms),
            )
            .behind(door.clone()),
        );
        let binding = FilesBinding {
            server: SERVER_URL.to_owned(),
            domain: DOMAIN.to_owned(),
            open: opener,
        };
        let (runtime, local) = crate::compose::build_searching(
            crate::graph::serve_config(state.path()),
            Some(SERVER_URL),
            Vec::new(),
            Vec::new(),
            vec![binding],
            None,
            Some(&door),
        )
        .expect("keeper-cli's list starts");
        let dispatch = Arc::new(runtime.wire_dispatcher(Arc::clone(&host) as _));
        let lock = Arc::new(DataLock::acquire(state.path(), "files test").expect("lock"));
        let server =
            Server::start(lock, dispatch, Limits::default(), Hooks::default()).expect("serve");
        let client = Client::connect(state.path(), "test")
            .await
            .expect("connect");
        Self {
            world,
            owner,
            state,
            _module_dir: module_dir,
            host,
            local,
            mode,
            server,
            client,
        }
    }

    async fn call(&self, id: &str, input: Value) -> Result<Value, keeper_wire_api::WireError> {
        self.client.call(id, input, Default::default()).await
    }

    fn set_mode(&self, mode: keeper_runtime_api::WriteMode) {
        *self.mode.lock().expect("mode") = mode;
    }

    /// The proposals recorded for the Settings list.
    fn recorded(&self) -> Vec<keeper_graph::wire_host::WireProposalRecord> {
        keeper_graph::wire_host::read_record(self.state.path())
    }

    async fn stop(self) {
        drop(self.client);
        self.server.stop().await;
    }
}

/// 123.7-AC4 and AC7 (files, second half), over a real socket on
/// keeper-cli's list against the files server: `files.put` is `REFUSED`
/// under `refuse`; under `propose` the same put becomes one file proposal,
/// addressed to the device's person for a week whatever the caller could
/// say, recorded, and nothing applied; `files.decide`, `files.acknowledge`,
/// `files.reverse` and `files.start_removal` are absent over the wire; the proposal is a row of
/// the Settings list's view model beside graph proposals, its operation
/// named, and approving it through the list's function applies the file.
#[tokio::test(flavor = "multi_thread")]
async fn a_put_over_the_socket_under_propose_is_one_file_proposal_the_list_approves() {
    use keeper_files_api::wire::Reviewers;
    use keeper_graph::wire_list::{
        decide_input, decide_operation, file_decision_vm, wire_proposals,
    };
    use keeper_graph_api::WireProposalStatus;
    use keeper_runtime_api::WriteMode;
    use keeper_wire_api::Code;

    let socket = Socket::start().await;
    let world = &socket.world;
    let target = json!({"server": SERVER_URL, "domain": DOMAIN});
    // "proposed over the socket\n", base64.
    let put = json!({"target": target, "content": "cHJvcG9zZWQgb3ZlciB0aGUgc29ja2V0Cg==",
                     "drive": DRIVE, "path": "A/w.txt"});

    let refused = socket
        .call("files.put", put.clone())
        .await
        .expect_err("refused");
    assert_eq!(refused.code, Code::Refused, "{refused:?}");
    let unknown = socket
        .call("nope.nothing", json!({}))
        .await
        .expect_err("unknown");
    for id in [
        "files.decide",
        "files.acknowledge",
        "files.reverse",
        "files.start_removal",
    ] {
        let absent = socket
            .call(id, json!({"target": target}))
            .await
            .expect_err(id);
        assert_eq!(absent, unknown, "{id} is reachable over the wire");
    }

    socket.set_mode(WriteMode::Propose);
    let before = keeper_runtime::system_now_ms();
    let proposed = socket.call("files.put", put).await.expect("proposed");
    assert_eq!(proposed["outcome"], "proposed", "{proposed}");
    assert!(!has_entry(world, "w.txt"), "a proposal applied the file");
    let id = proposed["proposal_id"].as_str().expect("proposal_id");
    let rows: Vec<_> = world
        .server
        .proposals()
        .into_iter()
        .filter(|p| p.proposal_id == id)
        .collect();
    assert_eq!(rows.len(), 1, "one file proposal");
    assert_eq!(rows[0].reviewers, Reviewers::Actors(vec!["o".to_owned()]));
    let week = i64::try_from(keeper_files_api::catalogue::WIRE_PROPOSAL_TTL_MS).expect("ms");
    let expires = rows[0].expires_at_ms.expect("expires");
    assert!(
        expires >= i64::try_from(before).expect("ms") + week,
        "{expires}"
    );
    // Recorded as a file proposal, its size counted against the caps.
    let record = socket.recorded();
    assert_eq!(record.len(), 1, "{record:?}");
    assert_eq!(record[0].module.as_deref(), Some("files"));
    assert!(record[0].bytes >= 36, "{record:?}");

    socket.owner.replica.pull();
    let list = wire_proposals(&socket.host, keeper_runtime::system_now_ms());
    assert_eq!(list.entries.len(), 1, "{list:?}");
    let entry = &list.entries[0];
    assert_eq!(entry.module, "files");
    assert_eq!(entry.proposal_id, id);
    assert_eq!(entry.status, WireProposalStatus::Open, "{entry:?}");
    assert!(entry.approvable, "{entry:?}");
    assert_eq!(entry.operations.len(), 1, "{entry:?}");
    assert_eq!(entry.operations[0].kind, "create");
    let titles: Vec<Option<&str>> = entry.operations[0]
        .names
        .iter()
        .map(|n| n.title.as_deref())
        .collect();
    assert_eq!(titles, [Some("w.txt"), Some("A")], "{entry:?}");

    assert_eq!(decide_operation(entry), "files.decide");
    let input = decide_input(entry, true).expect("approvable");
    let decided = socket.local.call(decide_operation(entry), input).await;
    let vm = file_decision_vm(&decided);
    assert!(vm.ok, "{decided:?}");
    assert!(has_entry(world, "w.txt"), "approved, the file is there");

    socket.stop().await;
}

/// graph-modules E09-REQ-14: a program reads which old versions of a drive may go,
/// and starts nothing in whichever write mode: over the socket, and on this
/// command line without one, in its own process, there is no such operation. The
/// owner is the device's person all the while.
#[tokio::test(flavor = "multi_thread")]
async fn no_program_starts_the_removal_of_old_versions() {
    use keeper_files_api::retention::{Layer, Scope, Setting};
    use keeper_runtime_api::{ErrorCode, WriteMode};
    use keeper_testkit::files::OldVersions;

    let socket = Socket::start().await;
    let server = &socket.world.server;
    server.set_old_versions(OldVersions {
        setting: Setting::new(90, Scope::Media, Vec::new()),
        layer: Some(Layer::Drive),
        now_ms: 1,
        ..OldVersions::default()
    });
    let target = json!({"server": SERVER_URL, "domain": DOMAIN});
    let listed = socket
        .call("files.old_versions", json!({"target": target}))
        .await
        .expect("a read");
    assert_eq!(listed["state"], "listed", "{listed}");
    let start = json!({"target": target, "setting": listed["setting"]});
    let commands = server.commands();
    let unknown = socket
        .call("nope.nothing", json!({}))
        .await
        .expect_err("unknown");
    for mode in [WriteMode::Refuse, WriteMode::Propose, WriteMode::Apply] {
        socket.set_mode(mode);
        for input in [start.clone(), json!({})] {
            let absent = socket.call("files.start_removal", input).await;
            assert_eq!(absent.expect_err("absent"), unknown, "{mode:?}");
        }
    }
    let in_process = socket
        .local
        .call("files.start_removal", start.clone())
        .await;
    let refused = in_process.expect_err("absent");
    assert_eq!(refused.code, ErrorCode::NotFound);
    assert_eq!(refused.reason, "unknown_operation");
    // The verb over a domain it opened itself.
    let printed = shaped(keeper_files::module::answer(
        &socket.owner.files,
        "files.start_removal",
        start,
    ));
    assert_eq!(printed["code"], "unknown_operation", "{printed}");
    assert_eq!(printed["error"], keeper_files::module::NOT_BY_A_COMMAND);
    assert_eq!(exit_code(&printed), 2, "{printed}");
    assert_eq!(server.commands(), commands, "nothing reached the server");
    assert_eq!(server.old_versions().expect("known").started, None);
    socket.stop().await;
}

/// The live entry named `name`, if any.
fn live(world: &World, name: &str) -> Option<keeper_files_api::rows::Entry> {
    world
        .server
        .entries()
        .into_iter()
        .find(|e| e.name == name && e.lifecycle == keeper_files_api::rows::Lifecycle::Live)
}

/// Owner 2026-12-01 ("3. yes"): `files.move` and `files.delete` over a real
/// socket on keeper-cli's list, in each write mode. Under `refuse` both are
/// `REFUSED` and nothing changes. Under `propose` each becomes one file
/// proposal (addressed to the device's person for a week, recorded,
/// nothing applied) whose Settings row shows the whole change — a move's
/// place before and after, a delete's place and the content it removes —
/// and approving it there applies it. Under `apply` each is applied on the
/// server (the move is the contract's `files.move`: the entry keeps its id
/// and content). In every mode a wire caller may not say whether, nor to
/// whom, it proposes, nor name a device path.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_and_a_delete_over_the_socket_follow_each_write_mode() {
    use keeper_files_api::wire::Reviewers;
    use keeper_graph::wire_list::{decide_input, decide_operation, wire_proposals};
    use keeper_graph_api::{WireProposalStatus, WireValueVm};
    use keeper_runtime_api::WriteMode;
    use keeper_wire_api::Code;

    let socket = Socket::start().await;
    let world = &socket.world;
    let root = world
        .server
        .entries()
        .into_iter()
        .find(|e| e.name == DRIVE)
        .expect("the drive's root")
        .id;
    world.server.mkdir("o", &root, "B");
    let moved_cid = world.store.seed(b"moved\n");
    let moved_id = world
        .server
        .create_file("o", &world.folder_a, "m.txt", &moved_cid, 6);
    let gone_cid = world.store.seed(b"gone\n");
    world
        .server
        .create_file("o", &world.folder_a, "d.txt", &gone_cid, 5);
    socket.owner.replica.pull();
    let target = json!({"server": SERVER_URL, "domain": DOMAIN});
    let mv = json!({"target": target, "drive": DRIVE, "path": "A/m.txt",
                    "to_drive": DRIVE, "to": "B/n.txt"});
    let rm = json!({"target": target, "drive": DRIVE, "path": "A/d.txt"});

    // refuse: nothing changes.
    for (id, input) in [("files.move", &mv), ("files.delete", &rm)] {
        let refused = socket.call(id, input.clone()).await.expect_err("refused");
        assert_eq!(refused.code, Code::Refused, "{id}: {refused:?}");
    }
    // In every mode: the wire rule's fields, and no device path.
    for mode in [WriteMode::Propose, WriteMode::Apply] {
        socket.set_mode(mode);
        for (id, input) in [("files.move", &mv), ("files.delete", &rm)] {
            for (field, value) in [
                ("propose", json!(false)),
                ("reviewers", json!(["o"])),
                ("reviewers_role", json!(true)),
                ("expires_at_ms", json!(1)),
                ("change_set", json!("01JF0000000000000000000008")),
            ] {
                let mut asked = input.clone();
                asked[field] = value;
                let refused = socket.call(id, asked).await.expect_err(field);
                assert_eq!(refused.code, Code::InvalidArgument, "{id} {field}");
                assert_eq!(
                    refused.field.as_deref(),
                    Some(format!("/{field}").as_str()),
                    "{id}: {refused:?}"
                );
            }
            let mut device = input.clone();
            device["file"] = json!("/etc/passwd");
            let refused = socket.call(id, device).await.expect_err("file");
            assert_eq!(refused.code, Code::InvalidArgument, "{id}: {refused:?}");
        }
    }
    assert!(socket.recorded().is_empty(), "nothing was proposed");
    assert!(live(world, "m.txt").is_some() && live(world, "d.txt").is_some());

    // propose: one file proposal each, nothing applied.
    socket.set_mode(WriteMode::Propose);
    let before = keeper_runtime::system_now_ms();
    let week = i64::try_from(keeper_files_api::catalogue::WIRE_PROPOSAL_TTL_MS).expect("ms");
    let mut ids = Vec::new();
    for (id, input) in [("files.move", &mv), ("files.delete", &rm)] {
        let proposed = socket.call(id, input.clone()).await.expect("proposed");
        assert_eq!(proposed["outcome"], "proposed", "{id}: {proposed}");
        let pid = proposed["proposal_id"].as_str().expect("id").to_owned();
        let row = world
            .server
            .proposals()
            .into_iter()
            .find(|p| p.proposal_id == pid)
            .expect("the proposal");
        assert_eq!(row.reviewers, Reviewers::Actors(vec!["o".to_owned()]));
        let expires = row.expires_at_ms.expect("expires");
        assert!(expires >= i64::try_from(before).expect("ms") + week, "{id}");
        ids.push(pid);
    }
    assert!(live(world, "m.txt").is_some(), "a proposal moved the file");
    assert!(live(world, "n.txt").is_none(), "a proposal moved the file");
    assert!(
        live(world, "d.txt").is_some(),
        "a proposal deleted the file"
    );
    let record = socket.recorded();
    assert_eq!(record.len(), 2, "{record:?}");
    assert!(record.iter().all(|r| r.module.as_deref() == Some("files")));

    // The Settings list shows each whole change.
    socket.owner.replica.pull();
    let list = wire_proposals(&socket.host, keeper_runtime::system_now_ms());
    assert_eq!(list.entries.len(), 2, "{list:?}");
    let row = |pid: &str| {
        list.entries
            .iter()
            .find(|e| e.proposal_id == pid)
            .expect("listed")
    };
    let text = |s: &str| Value::from(s).to_string();
    let moving = row(&ids[0]);
    assert_eq!(moving.module, "files");
    assert_eq!(moving.status, WireProposalStatus::Open);
    assert!(moving.approvable, "{moving:?}");
    assert_eq!(moving.operations[0].kind, "move");
    assert_eq!(
        moving.operations[0].names[0].title.as_deref(),
        Some("m.txt")
    );
    assert!(
        moving.operations[0].values.contains(&WireValueVm {
            field: "path".to_owned(),
            old: Some(text("notes/A/m.txt")),
            new: text("notes/B/n.txt"),
            generated: false,
        }),
        "{moving:?}"
    );
    let deleting = row(&ids[1]);
    assert!(deleting.approvable, "{deleting:?}");
    assert_eq!(deleting.operations[0].kind, "delete");
    let values = &deleting.operations[0].values;
    assert!(
        values.contains(&WireValueVm {
            field: "path".to_owned(),
            old: None,
            new: text("notes/A/d.txt"),
            generated: false,
        }) && values.contains(&WireValueVm {
            field: "content_id".to_owned(),
            old: None,
            new: text(&gone_cid),
            generated: false,
        }),
        "{deleting:?}"
    );
    // Approved there, each applies.
    for entry in [moving, deleting] {
        let input = decide_input(entry, true).expect("approvable");
        let decided = socket.local.call(decide_operation(entry), input).await;
        assert!(decided.is_ok(), "{decided:?}");
    }
    let moved = live(world, "n.txt").expect("moved on approval");
    assert_eq!(moved.id, moved_id);
    assert!(live(world, "m.txt").is_none() && live(world, "d.txt").is_none());

    // apply: applied on the server; the move keeps the entry and its bytes.
    socket.set_mode(WriteMode::Apply);
    socket.owner.replica.pull();
    let back = json!({"target": target, "drive": DRIVE, "path": "B/n.txt",
                      "to_drive": DRIVE, "to": "A/back.txt"});
    let applied = socket.call("files.move", back).await.expect("applied");
    assert_eq!(applied["outcome"], "accepted", "{applied}");
    let back = live(world, "back.txt").expect("moved back");
    assert_eq!(back.id, moved_id);
    assert_eq!(back.content_id.as_deref(), Some(moved_cid.as_str()));
    assert_eq!(back.parent_id, world.folder_a);
    socket.owner.replica.pull();
    let rm = json!({"target": target, "drive": DRIVE, "path": "A/back.txt"});
    let applied = socket.call("files.delete", rm).await.expect("applied");
    assert_eq!(applied["outcome"], "accepted", "{applied}");
    assert!(live(world, "back.txt").is_none(), "deleted");
    assert_eq!(socket.recorded().len(), 2, "apply proposes nothing");

    socket.stop().await;
}

/// A wire caller's paths are drive-relative and read through keeper-paths
/// (123.7 SECURITY): a move from or to, or a delete of, a path that climbs
/// out of its drive or names the device's root is refused before anything
/// is sent, in `apply` as in `propose`. One socket per path: three writes
/// stay under the wire's burst limit (DR-11), which refused paths count
/// against as every write reaching a handler does.
#[tokio::test(flavor = "multi_thread")]
async fn a_wire_move_or_delete_outside_its_drive_is_refused() {
    use keeper_runtime_api::WriteMode;
    use keeper_wire_api::Code;

    for mode in [WriteMode::Propose, WriteMode::Apply] {
        for bad in ["../A/s.txt", "/etc/passwd", "A/../../s.txt", "A/./s.txt"] {
            let socket = Socket::start().await;
            let world = &socket.world;
            let cid = world.store.seed(b"stays\n");
            world
                .server
                .create_file("o", &world.folder_a, "s.txt", &cid, 6);
            socket.owner.replica.pull();
            socket.set_mode(mode);
            let target = json!({"server": SERVER_URL, "domain": DOMAIN});
            let commands = world.server.commands();
            let cases = [
                (
                    "files.delete",
                    json!({"target": target, "drive": DRIVE, "path": bad}),
                ),
                (
                    "files.move",
                    json!({"target": target, "drive": DRIVE, "path": bad,
                           "to_drive": DRIVE, "to": "A/t.txt"}),
                ),
                (
                    "files.move",
                    json!({"target": target, "drive": DRIVE, "path": "A/s.txt",
                           "to_drive": DRIVE, "to": bad}),
                ),
            ];
            for (id, input) in cases {
                let refused = socket.call(id, input.clone()).await.expect_err(bad);
                assert_eq!(refused.code, Code::InvalidArgument, "{id} {input}");
                assert_eq!(
                    refused.field.as_deref(),
                    Some("/path_refused"),
                    "{id} {input}: {refused:?}"
                );
            }
            assert_eq!(world.server.commands(), commands, "{bad}: nothing sent");
            assert!(socket.recorded().is_empty(), "{bad}: nothing proposed");
            assert!(live(world, "s.txt").is_some(), "{bad}");
            socket.stop().await;
        }
    }
}

/// A socket tool never moves or deletes a drive (123.7 review, note 1): a
/// wire `files.delete`, `files.move` or proposed move or delete naming a
/// drive's root by path (no path, or an empty one) is `INVALID_ARGUMENT`
/// `path_refused` in every write mode, before the mode is read; named by
/// its entry id it is refused the same way once the replica is read (under
/// `refuse`, as every write is). Nothing is sent, nothing proposed, and the
/// root stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_wire_move_or_delete_of_a_drive_root_is_refused_in_every_mode() {
    use keeper_runtime_api::WriteMode;
    use keeper_wire_api::Code;

    for mode in [WriteMode::Refuse, WriteMode::Propose, WriteMode::Apply] {
        let socket = Socket::start().await;
        let world = &socket.world;
        let root = world
            .server
            .entries()
            .into_iter()
            .find(|e| e.name == DRIVE)
            .expect("the drive's root")
            .id;
        socket.owner.replica.pull();
        socket.set_mode(mode);
        let target = json!({"server": SERVER_URL, "domain": DOMAIN});
        let commands = world.server.commands();
        let by_path = [
            ("files.delete", json!({"target": target, "drive": DRIVE})),
            (
                "files.delete",
                json!({"target": target, "drive": DRIVE, "path": ""}),
            ),
            (
                "files.move",
                json!({"target": target, "drive": DRIVE, "to_drive": DRIVE, "to": "A/r"}),
            ),
            (
                "files.move",
                json!({"target": target, "drive": DRIVE, "path": "",
                       "to_drive": DRIVE, "to": "A/r"}),
            ),
            (
                "files.propose",
                json!({"target": target, "drive": DRIVE, "delete": true}),
            ),
            (
                "files.propose",
                json!({"target": target, "drive": DRIVE, "path": "",
                       "to_drive": DRIVE, "to": "A/r"}),
            ),
        ];
        for (id, input) in by_path {
            let refused = socket.call(id, input.clone()).await.expect_err("root");
            assert_eq!(refused.code, Code::InvalidArgument, "{mode:?} {id} {input}");
            assert_eq!(
                refused.field.as_deref(),
                Some("/path_refused"),
                "{mode:?} {id} {input}: {refused:?}"
            );
        }
        let by_entry = [
            ("files.delete", json!({"target": target, "entry": root})),
            (
                "files.move",
                json!({"target": target, "entry": root, "to_drive": DRIVE, "to": "A/r"}),
            ),
            (
                "files.propose",
                json!({"target": target, "entry": root, "delete": true}),
            ),
        ];
        for (id, input) in by_entry {
            let refused = socket.call(id, input.clone()).await.expect_err("root");
            if mode == WriteMode::Refuse {
                assert_eq!(refused.code, Code::Refused, "{id} {input}");
            } else {
                assert_eq!(refused.code, Code::InvalidArgument, "{mode:?} {id} {input}");
                assert_eq!(
                    refused.field.as_deref(),
                    Some("/path_refused"),
                    "{mode:?} {id} {input}: {refused:?}"
                );
            }
        }
        assert_eq!(world.server.commands(), commands, "{mode:?}: nothing sent");
        assert!(socket.recorded().is_empty(), "{mode:?}: nothing proposed");
        assert!(
            world
                .server
                .entries()
                .iter()
                .any(|e| e.id == root && e.lifecycle == keeper_files_api::rows::Lifecycle::Live),
            "{mode:?}: the drive stays"
        );
        socket.stop().await;
    }
}

/// The Settings row of a proposed delete shows what the proposal recorded
/// (123.7 review, note 2): the revision it deletes, and that revision's
/// content while the file is still at it. Once the file changed after the
/// proposal, the row says so, shows no content the proposal never saw, and
/// offers no approve (keeper-hq's revision check would refuse it).
#[tokio::test(flavor = "multi_thread")]
async fn a_delete_row_shows_the_proposed_revision_and_says_when_the_file_changed() {
    use keeper_graph::wire_list::wire_proposals;
    use keeper_runtime_api::WriteMode;

    let socket = Socket::start().await;
    let world = &socket.world;
    let before_cid = world.store.seed(b"before\n");
    let id = world
        .server
        .create_file("o", &world.folder_a, "d.txt", &before_cid, 7);
    socket.owner.replica.pull();
    socket.set_mode(WriteMode::Propose);
    let target = json!({"server": SERVER_URL, "domain": DOMAIN});
    let proposed = socket
        .call(
            "files.delete",
            json!({"target": target, "drive": DRIVE, "path": "A/d.txt"}),
        )
        .await
        .expect("proposed");
    let pid = proposed["proposal_id"].as_str().expect("id").to_owned();
    let revision = world.server.entry(&id).expect("d.txt").revision;
    let row = || {
        socket.owner.replica.pull();
        wire_proposals(&socket.host, keeper_runtime::system_now_ms())
            .entries
            .into_iter()
            .find(|e| e.proposal_id == pid)
            .expect("listed")
    };
    let field = |entry: &keeper_graph_api::WireProposalVm, name: &str| {
        entry.operations[0]
            .values
            .iter()
            .find(|v| v.field == name)
            .map(|v| v.new.clone())
    };
    let text = |s: &str| Value::from(s).to_string();

    let open = row();
    assert!(!open.operations[0].changed_since_proposed, "{open:?}");
    assert!(open.approvable, "{open:?}");
    assert_eq!(field(&open, "revision"), Some(text(&revision)));
    assert_eq!(field(&open, "content_id"), Some(text(&before_cid)));

    // The file changes after the proposal.
    let after_cid = world.store.seed(b"after, changed\n");
    world.server.add_object(&after_cid);
    let owner = Caller::Person {
        actor_id: "o".to_owned(),
        role: Role::Owner,
        domain_person: false,
    };
    world
        .server
        .apply(
            &owner,
            "o.1",
            "files.put",
            json!({"version": 1, "request_id": "01JF0000000000000000000009",
                   "context_id": null, "payload": {"operation": {
                       "op": "replace", "id": id, "expected_revision": revision,
                       "content_id": after_cid, "size": 15}}}),
        )
        .expect("replaced");
    assert_ne!(world.server.entry(&id).expect("d.txt").revision, revision);

    let changed = row();
    assert!(changed.operations[0].changed_since_proposed, "{changed:?}");
    assert!(!changed.approvable, "{changed:?}");
    assert_eq!(field(&changed, "revision"), Some(text(&revision)));
    assert_eq!(field(&changed, "content_id"), None, "{changed:?}");

    socket.stop().await;
}

/// 120.2-AC28: `files releases --json` gives a member who opens every source
/// the release's origin, and one who does not only who released it, "from a
/// domain you cannot open", naming no source.
#[test]
fn releases_name_their_origin_only_to_who_opens_every_source() {
    use keeper_files_api::agent_write::{ReleaseItem, ReleaseOrigin, ReleasesPage};
    let item = |origin: Option<ReleaseOrigin>| ReleaseItem {
        seq: "7".to_owned(),
        id: "01JREL".to_owned(),
        drive: "tango".to_owned(),
        entry_id: "e1".to_owned(),
        revision: "r1".to_owned(),
        event_id: "ev1".to_owned(),
        released_by_actor: "pat".to_owned(),
        released_at_ms: 1,
        origin,
    };
    let name = |actor: &str| format!("Name of {actor}");
    let member = releases_answer(
        &ReleasesPage {
            releases: vec![item(Some(ReleaseOrigin {
                sources: vec!["sierra".to_owned()],
                session_id: "s1".to_owned(),
                approval: "sierra/01JAPP".to_owned(),
            }))],
            scanned_through: "7".to_owned(),
        },
        &name,
    );
    assert_eq!(
        member["releases"][0]["origin"]["sources"],
        json!(["sierra"])
    );
    assert!(member["releases"][0].get("sentence").is_none());
    assert_eq!(member["scanned_through"], json!("7"));

    let outsider = releases_answer(
        &ReleasesPage {
            releases: vec![item(None)],
            scanned_through: "7".to_owned(),
        },
        &name,
    );
    assert_eq!(
        outsider["releases"][0]["sentence"],
        json!("released by Name of pat from a domain you cannot open")
    );
    assert_eq!(outsider["releases"][0]["origin"], Value::Null);
    assert!(!outsider.to_string().contains("sierra"));
}

/// 119.6 closing review M-714-4: `serve`'s files module under a credential
/// the server refuses hands out nothing: the open fails (asked again at
/// every open, never folded into "no transfer, the cache answers"), and the
/// token the server takes opens.
#[test]
fn s1196_m714_4_serve_opens_no_files_under_a_refused_credential() {
    let world = World::new();
    let replica = FilesReplica::new(Arc::clone(&world.server), "r", "r.1", Role::Reviewer);
    let state = TempDir::new().expect("state");
    let url = world.store.server_url();
    let refused = bindings_over(
        state.path(),
        &url,
        &[replica.source(DOMAIN)],
        Some("not-the-token"),
    );
    for _ in 0..2 {
        assert!(
            (refused[0].open)().is_err(),
            "a refused credential opened the files module"
        );
    }
    let taken = bindings_over(
        state.path(),
        &url,
        &[replica.source(DOMAIN)],
        Some(world.store.token()),
    );
    assert!((taken[0].open)().is_ok());
}

#[test]
fn a_folder_of_200_entries_moves_to_another_drive_in_batches() {
    use std::collections::{HashMap, HashSet};

    use keeper_files_api::rows::{Kind, Lifecycle};

    let world = World::new();
    let other_root = world.server.create_drive("owner", "other");
    let notes_root = world
        .server
        .entries()
        .into_iter()
        .find(|e| e.is_root() && e.name == DRIVE)
        .expect("notes drive root")
        .id;
    let bulk = world.server.mkdir("owner", &notes_root, "Bulk");

    let mut original_cids: HashMap<String, String> = HashMap::with_capacity(200);
    let mut id_f150 = String::new();
    for i in 0..200 {
        let name = format!("f{i:03}.txt");
        let body = format!("bulk-file-{i:03}\n");
        let cid = world.store.seed(body.as_bytes());
        let id = world
            .server
            .create_file("owner", &bulk, &name, &cid, body.len() as u64);
        if i == 150 {
            id_f150.clone_from(&id);
        }
        original_cids.insert(id, cid);
    }

    let dev = person(&world, "ed", "ed.1", Role::Editor);
    dev.files.subscribe_drives().expect("subscribe drives");
    dev.replica.pull();

    let bytes_before = world.store.store_bytes_received();
    world
        .server
        .move_entry("owner", &id_f150, &bulk, "g150.txt");

    let move_args = [
        "move",
        "--drive",
        DRIVE,
        "Bulk",
        "--to-drive",
        "other",
        "--to",
        "Bulk",
    ];
    let err = run_err(&dev.files, &move_args);
    assert_eq!(err["code"], "conflict", "{err}");

    let other_drive_key = keeper_files_api::ids::drive_key(DOMAIN, "other");
    let notes_drive_key = keeper_files_api::ids::drive_key(DOMAIN, DRIVE);

    let mid = world.server.entries();
    let other_bulks: Vec<_> = mid
        .iter()
        .filter(|e| {
            e.drive_key == other_drive_key
                && e.parent_id == other_root
                && e.name == "Bulk"
                && e.kind == Kind::Dir
                && e.lifecycle == Lifecycle::Live
        })
        .collect();
    assert_eq!(
        other_bulks.len(),
        1,
        "expected one live Bulk folder in other after first batch"
    );
    let other_bulk_id = other_bulks[0].id.clone();

    let in_other = mid
        .iter()
        .filter(|e| {
            e.parent_id == other_bulk_id && e.kind == Kind::File && e.lifecycle == Lifecycle::Live
        })
        .count();
    assert!(
        in_other > 0 && in_other < 200,
        "expected partial move into other:Bulk, got {in_other}"
    );
    assert!(
        mid.iter().any(|e| {
            e.id == bulk && e.drive_key == notes_drive_key && e.lifecycle == Lifecycle::Live
        }),
        "notes:Bulk must remain live after interrupted move"
    );
    let in_notes = mid
        .iter()
        .filter(|e| e.parent_id == bulk && e.kind == Kind::File && e.lifecycle == Lifecycle::Live)
        .count();
    assert_eq!(
        in_other + in_notes,
        200,
        "every file must remain in either notes:Bulk or other:Bulk"
    );

    dev.replica.pull();
    let ok = run_ok(&dev.files, &move_args);
    assert_eq!(ok["outcome"], "accepted", "{ok}");

    let after = world.server.entries();
    let final_other_bulks: Vec<_> = after
        .iter()
        .filter(|e| {
            e.drive_key == other_drive_key
                && e.name == "Bulk"
                && e.kind == Kind::Dir
                && e.lifecycle == Lifecycle::Live
        })
        .collect();
    assert_eq!(
        final_other_bulks.len(),
        1,
        "resume must reuse the single Bulk folder in other"
    );
    assert_eq!(final_other_bulks[0].id, other_bulk_id);

    let moved_files: Vec<_> = after
        .iter()
        .filter(|e| {
            e.parent_id == other_bulk_id && e.kind == Kind::File && e.lifecycle == Lifecycle::Live
        })
        .collect();
    assert_eq!(moved_files.len(), 200);

    let moved_ids: HashSet<&str> = moved_files.iter().map(|e| e.id.as_str()).collect();
    let expected_ids: HashSet<&str> = original_cids.keys().map(String::as_str).collect();
    assert_eq!(moved_ids, expected_ids);

    let moved_names: HashSet<&str> = moved_files.iter().map(|e| e.name.as_str()).collect();
    assert!(moved_names.contains("g150.txt"));
    assert!(!moved_names.contains("f150.txt"));
    for i in 0..200 {
        if i != 150 {
            let expected_name = format!("f{i:03}.txt");
            assert!(
                moved_names.contains(expected_name.as_str()),
                "missing {expected_name}"
            );
        }
    }

    assert!(
        !after
            .iter()
            .any(|e| e.id == bulk && e.lifecycle == Lifecycle::Live),
        "notes:Bulk must no longer be live after move completes"
    );
    assert_eq!(world.store.store_bytes_received(), bytes_before);

    for cid in original_cids.values() {
        let live_for_cid = after
            .iter()
            .filter(|e| {
                e.lifecycle == Lifecycle::Live && e.content_id.as_deref() == Some(cid.as_str())
            })
            .count();
        assert_eq!(
            live_for_cid, 1,
            "expected exactly one live entry for content_id {cid}"
        );
    }
}

#[test]
fn large_drive_root_move_is_refused_and_drive_survives() {
    use keeper_files_api::rows::{Kind, Lifecycle};

    let world = World::new();
    let other_root = world.server.create_drive("owner", "other");
    let notes_root = world
        .server
        .entries()
        .into_iter()
        .find(|e| e.is_root() && e.name == DRIVE)
        .expect("notes drive root")
        .id;

    for i in 0..70 {
        let name = format!("r{i:03}.txt");
        let body = format!("root-file-{i:03}\n");
        let cid = world.store.seed(body.as_bytes());
        world
            .server
            .create_file("owner", &notes_root, &name, &cid, body.len() as u64);
    }

    let dev = person(&world, "ed", "ed.1", Role::Editor);
    dev.files.subscribe_drives().expect("subscribe drives");
    dev.replica.pull();

    let err = run_err(
        &dev.files,
        &[
            "move",
            "--entry",
            &notes_root,
            "--to-drive",
            "other",
            "--to",
            "NotesCopy",
        ],
    );
    assert_ne!(err["code"], Value::Null, "{err}");

    let after = world.server.entries();
    assert!(
        after
            .iter()
            .any(|e| e.id == notes_root && e.lifecycle == Lifecycle::Live),
        "notes drive root must remain live"
    );
    let still_in_notes = after
        .iter()
        .filter(|e| {
            e.parent_id == notes_root && e.kind == Kind::File && e.lifecycle == Lifecycle::Live
        })
        .count();
    assert_eq!(still_in_notes, 70, "all 70 files must remain in notes root");
    let in_other = after
        .iter()
        .filter(|e| {
            e.parent_id == other_root && e.id != other_root && e.lifecycle == Lifecycle::Live
        })
        .count();
    assert_eq!(in_other, 0, "other drive must remain untouched");
}

#[test]
fn cross_drive_move_resumes_when_remainder_is_within_change_limit() {
    use std::collections::HashSet;

    use keeper_files_api::rows::{Kind, Lifecycle};

    let world = World::new();
    let other_root = world.server.create_drive("owner", "other");
    let notes_root = world
        .server
        .entries()
        .into_iter()
        .find(|e| e.is_root() && e.name == DRIVE)
        .expect("notes drive root")
        .id;
    let bulk = world.server.mkdir("owner", &notes_root, "Bulk");

    let mut id_f065 = String::new();
    for i in 0..70 {
        let name = format!("f{i:03}.txt");
        let body = format!("small-bulk-{i:03}\n");
        let cid = world.store.seed(body.as_bytes());
        let id = world
            .server
            .create_file("owner", &bulk, &name, &cid, body.len() as u64);
        if i == 65 {
            id_f065 = id;
        }
    }

    let dev = person(&world, "ed", "ed.1", Role::Editor);
    dev.files.subscribe_drives().expect("subscribe drives");
    dev.replica.pull();

    world
        .server
        .move_entry("owner", &id_f065, &bulk, "g065.txt");

    let move_args = [
        "move",
        "--drive",
        DRIVE,
        "Bulk",
        "--to-drive",
        "other",
        "--to",
        "Bulk",
    ];
    let err = run_err(&dev.files, &move_args);
    assert_eq!(err["code"], "conflict", "{err}");

    let other_drive_key = keeper_files_api::ids::drive_key(DOMAIN, "other");
    let mid = world.server.entries();
    let other_bulk_id = mid
        .iter()
        .find(|e| {
            e.drive_key == other_drive_key
                && e.parent_id == other_root
                && e.name == "Bulk"
                && e.kind == Kind::Dir
                && e.lifecycle == Lifecycle::Live
        })
        .expect("other:Bulk created in batch 1")
        .id
        .clone();
    let moved_in_batch1 = mid
        .iter()
        .filter(|e| {
            e.parent_id == other_bulk_id && e.kind == Kind::File && e.lifecycle == Lifecycle::Live
        })
        .count();
    assert_eq!(moved_in_batch1, 63, "batch 1 must move 63 files, leaving 7");

    dev.replica.pull();
    let ok = run_ok(&dev.files, &move_args);
    assert_eq!(ok["outcome"], "accepted", "{ok}");

    let after = world.server.entries();
    let final_bulks: Vec<_> = after
        .iter()
        .filter(|e| {
            e.drive_key == other_drive_key
                && e.parent_id == other_root
                && e.name == "Bulk"
                && e.kind == Kind::Dir
                && e.lifecycle == Lifecycle::Live
        })
        .collect();
    assert_eq!(final_bulks.len(), 1);
    assert_eq!(final_bulks[0].id, other_bulk_id);

    let moved_names: HashSet<_> = after
        .iter()
        .filter(|e| {
            e.parent_id == other_bulk_id && e.kind == Kind::File && e.lifecycle == Lifecycle::Live
        })
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(moved_names.len(), 70);
    assert!(moved_names.contains("g065.txt"));
    assert!(!moved_names.contains("f065.txt"));
    assert!(
        !after
            .iter()
            .any(|e| e.id == bulk && e.lifecycle == Lifecycle::Live),
        "notes:Bulk must be deleted after resume"
    );
}

#[test]
fn nested_cross_drive_split_resumes_into_existing_child_folder() {
    use std::collections::HashSet;

    use keeper_files_api::rows::{Kind, Lifecycle};

    let world = World::new();
    let other_root = world.server.create_drive("owner", "other");
    let notes_root = world
        .server
        .entries()
        .into_iter()
        .find(|e| e.is_root() && e.name == DRIVE)
        .expect("notes drive root")
        .id;
    let bulk = world.server.mkdir("owner", &notes_root, "Bulk");
    let child_c = world.server.mkdir("owner", &bulk, "C");

    let mut id_f065 = String::new();
    for i in 0..70 {
        let name = format!("f{i:03}.txt");
        let body = format!("nested-file-{i:03}\n");
        let cid = world.store.seed(body.as_bytes());
        let id = world
            .server
            .create_file("owner", &child_c, &name, &cid, body.len() as u64);
        if i == 65 {
            id_f065 = id;
        }
    }

    let dev = person(&world, "ed", "ed.1", Role::Editor);
    dev.files.subscribe_drives().expect("subscribe drives");
    dev.replica.pull();

    world
        .server
        .move_entry("owner", &id_f065, &child_c, "g065.txt");

    let move_args = [
        "move",
        "--drive",
        DRIVE,
        "Bulk",
        "--to-drive",
        "other",
        "--to",
        "Bulk",
    ];
    let err = run_err(&dev.files, &move_args);
    assert_eq!(err["code"], "conflict", "{err}");

    let other_drive_key = keeper_files_api::ids::drive_key(DOMAIN, "other");
    let mid = world.server.entries();
    let other_bulk_id = mid
        .iter()
        .find(|e| {
            e.drive_key == other_drive_key
                && e.parent_id == other_root
                && e.name == "Bulk"
                && e.kind == Kind::Dir
                && e.lifecycle == Lifecycle::Live
        })
        .expect("other:Bulk created")
        .id
        .clone();
    let other_c_id = mid
        .iter()
        .find(|e| {
            e.drive_key == other_drive_key
                && e.parent_id == other_bulk_id
                && e.name == "C"
                && e.kind == Kind::Dir
                && e.lifecycle == Lifecycle::Live
        })
        .expect("other:Bulk/C created")
        .id
        .clone();
    let in_other_c = mid
        .iter()
        .filter(|e| {
            e.parent_id == other_c_id && e.kind == Kind::File && e.lifecycle == Lifecycle::Live
        })
        .count();
    assert!(in_other_c > 0 && in_other_c < 70, "got {in_other_c}");

    dev.replica.pull();
    let ok = run_ok(&dev.files, &move_args);
    assert_eq!(ok["outcome"], "accepted", "{ok}");

    let after = world.server.entries();
    let final_cs: Vec<_> = after
        .iter()
        .filter(|e| {
            e.drive_key == other_drive_key
                && e.parent_id == other_bulk_id
                && e.name == "C"
                && e.kind == Kind::Dir
                && e.lifecycle == Lifecycle::Live
        })
        .collect();
    assert_eq!(final_cs.len(), 1);
    assert_eq!(final_cs[0].id, other_c_id);

    let moved_names: HashSet<_> = after
        .iter()
        .filter(|e| {
            e.parent_id == other_c_id && e.kind == Kind::File && e.lifecycle == Lifecycle::Live
        })
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(moved_names.len(), 70);
    assert!(moved_names.contains("g065.txt"));
    assert!(!moved_names.contains("f065.txt"));
    assert!(
        !after
            .iter()
            .any(|e| (e.id == bulk || e.id == child_c) && e.lifecycle == Lifecycle::Live),
        "source Bulk and C must no longer be live"
    );
}

#[test]
fn cross_drive_move_counts_deleted_descendants_when_splitting() {
    use keeper_files_api::rows::{Kind, Lifecycle};

    let world = World::new();
    let other_root = world.server.create_drive("owner", "other");
    let notes_root = world
        .server
        .entries()
        .into_iter()
        .find(|e| e.is_root() && e.name == DRIVE)
        .expect("notes drive root")
        .id;
    let bulk = world.server.mkdir("owner", &notes_root, "Bulk");
    let child_c = world.server.mkdir("owner", &bulk, "C");

    for i in 0..40 {
        let name = format!("b{i:02}.txt");
        let body = format!("bulk-live-{i:02}\n");
        let cid = world.store.seed(body.as_bytes());
        world
            .server
            .create_file("owner", &bulk, &name, &cid, body.len() as u64);
    }
    for i in 0..70 {
        let name = format!("c{i:02}.txt");
        let body = format!("c-file-{i:02}\n");
        let cid = world.store.seed(body.as_bytes());
        let id = world
            .server
            .create_file("owner", &child_c, &name, &cid, body.len() as u64);
        if i >= 50 {
            world.server.delete_entry("owner", &id);
        }
    }

    let dev = person(&world, "ed", "ed.1", Role::Editor);
    dev.files.subscribe_drives().expect("subscribe drives");
    dev.replica.pull();

    let ok = run_ok(
        &dev.files,
        &[
            "move",
            "--drive",
            DRIVE,
            "Bulk",
            "--to-drive",
            "other",
            "--to",
            "Bulk",
        ],
    );
    assert_eq!(ok["outcome"], "accepted", "{ok}");

    let other_drive_key = keeper_files_api::ids::drive_key(DOMAIN, "other");
    let after = world.server.entries();
    let other_bulk_id = after
        .iter()
        .find(|e| {
            e.drive_key == other_drive_key
                && e.parent_id == other_root
                && e.name == "Bulk"
                && e.kind == Kind::Dir
                && e.lifecycle == Lifecycle::Live
        })
        .expect("other:Bulk")
        .id
        .clone();
    let other_c_id = after
        .iter()
        .find(|e| {
            e.drive_key == other_drive_key
                && e.parent_id == other_bulk_id
                && e.name == "C"
                && e.kind == Kind::Dir
                && e.lifecycle == Lifecycle::Live
        })
        .expect("other:Bulk/C")
        .id
        .clone();
    let bulk_files = after
        .iter()
        .filter(|e| {
            e.parent_id == other_bulk_id && e.kind == Kind::File && e.lifecycle == Lifecycle::Live
        })
        .count();
    let c_files = after
        .iter()
        .filter(|e| {
            e.parent_id == other_c_id && e.kind == Kind::File && e.lifecycle == Lifecycle::Live
        })
        .count();
    assert_eq!(bulk_files, 40);
    assert_eq!(c_files, 50);
    assert!(
        !after
            .iter()
            .any(|e| (e.id == bulk || e.id == child_c) && e.lifecycle == Lifecycle::Live),
        "source Bulk and C must no longer be live"
    );
}

#[test]
fn renamed_recorded_split_target_is_not_reused() {
    use keeper_files_api::rows::{Kind, Lifecycle};

    let world = World::new();
    let other_root = world.server.create_drive("owner", "other");
    let notes_root = world
        .server
        .entries()
        .into_iter()
        .find(|e| e.is_root() && e.name == DRIVE)
        .expect("notes drive root")
        .id;
    let bulk = world.server.mkdir("owner", &notes_root, "Bulk");

    let mut id_f065 = String::new();
    for i in 0..70 {
        let name = format!("f{i:03}.txt");
        let body = format!("rename-target-{i:03}\n");
        let cid = world.store.seed(body.as_bytes());
        let id = world
            .server
            .create_file("owner", &bulk, &name, &cid, body.len() as u64);
        if i == 65 {
            id_f065 = id;
        }
    }

    let dev = person(&world, "ed", "ed.1", Role::Editor);
    dev.files.subscribe_drives().expect("subscribe drives");
    dev.replica.pull();

    world
        .server
        .move_entry("owner", &id_f065, &bulk, "g065.txt");

    let move_args = [
        "move",
        "--drive",
        DRIVE,
        "Bulk",
        "--to-drive",
        "other",
        "--to",
        "Bulk",
    ];
    let err = run_err(&dev.files, &move_args);
    assert_eq!(err["code"], "conflict", "{err}");

    let other_drive_key = keeper_files_api::ids::drive_key(DOMAIN, "other");
    let mid = world.server.entries();
    let first_target_id = mid
        .iter()
        .find(|e| {
            e.drive_key == other_drive_key
                && e.parent_id == other_root
                && e.name == "Bulk"
                && e.kind == Kind::Dir
                && e.lifecycle == Lifecycle::Live
        })
        .expect("first other:Bulk")
        .id
        .clone();

    world
        .server
        .move_entry("owner", &first_target_id, &other_root, "MovedAside");

    dev.replica.pull();
    let ok = run_ok(&dev.files, &move_args);
    assert_eq!(ok["outcome"], "accepted", "{ok}");

    let after = world.server.entries();
    let new_bulk = after
        .iter()
        .find(|e| {
            e.drive_key == other_drive_key
                && e.parent_id == other_root
                && e.name == "Bulk"
                && e.kind == Kind::Dir
                && e.lifecycle == Lifecycle::Live
        })
        .expect("new other:Bulk created");
    assert_ne!(new_bulk.id, first_target_id);

    let in_moved_aside = after
        .iter()
        .filter(|e| {
            e.parent_id == first_target_id && e.kind == Kind::File && e.lifecycle == Lifecycle::Live
        })
        .count();
    let in_new_bulk = after
        .iter()
        .filter(|e| {
            e.parent_id == new_bulk.id && e.kind == Kind::File && e.lifecycle == Lifecycle::Live
        })
        .count();
    assert_eq!(in_moved_aside, 63);
    assert_eq!(in_new_bulk, 7);
    assert!(
        !after
            .iter()
            .any(|e| e.id == bulk && e.lifecycle == Lifecycle::Live),
        "notes:Bulk must no longer be live"
    );
}

fn write_token_file(dir: &Path, token: &str) -> PathBuf {
    let path = dir.join("token");
    fs::write(&path, token).expect("write token file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("0600");
    }
    path
}
fn seed_replica(state: &Path, database: &str, client: &str) {
    let replica = SyncularReplica::open(ReplicaSpec {
        database: database.to_owned(),
        path: state.join(format!("{database}.sqlite")),
        client_id: Some(client.to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("seed replica");
    replica.close();
    replica.join();
}

/// Seed a replica SQLite file whose base files/graph units and named drives are
/// registered through `SyncularReplica` (with real SSP2 registration ids) and
/// marked whole as if already pulled from the server before going offline.
fn seed_pulled_replica(state: &Path, database: &str, actor: &str, client: &str, drives: &[&str]) {
    let mut units = keeper_files::units(database, actor, client);
    for drive in drives {
        units.push(keeper_ports::Unit::of(
            keeper_files::DRIVE_VARIABLE,
            &format!("{database}/{drive}"),
        ));
    }
    let replica = SyncularReplica::open(ReplicaSpec {
        database: database.to_owned(),
        path: state.join(format!("{database}.sqlite")),
        client_id: Some(client.to_owned()),
        link: None,
        units,
        watch_presence: None,
    })
    .expect("seed pulled replica");
    replica.close();
    replica.join();
    let conn = rusqlite::Connection::open(state.join(format!("{database}.sqlite")))
        .expect("open replica sqlite");
    conn.execute(
        "UPDATE _syncular_units SET status = 'active', cursor = NULL, bootstrap_state = NULL",
        [],
    )
    .expect("mark seeded units pulled");
    conn.execute("DELETE FROM _syncular_meta WHERE key = 'keeperArrears'", [])
        .expect("clear arrears");
}

fn seed_replica_with_outbox(state: &Path, database: &str, client: &str) {
    use keeper_ports::RowOp;
    let replica = SyncularReplica::open(ReplicaSpec {
        database: database.to_owned(),
        path: state.join(format!("{database}.sqlite")),
        client_id: Some(client.to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("seed replica");
    let Value::Object(values) = json!({
        "id": "m-offline-1",
        "session_id": "local.1",
        "page_key": "local.1/2026-10",
        "role": "person",
        "body": "offline",
        "created_at_ms": 1_792_000_000_000_i64,
        "author_actor": "",
        "author_client": "",
    }) else {
        unreachable!()
    };
    replica
        .mutate(vec![RowOp::Upsert {
            table: "messages".to_owned(),
            values,
            base_version: None,
        }])
        .expect("enqueue offline commit");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while replica.state().outbox == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(replica.state().outbox > 0, "expected pending outbox commit");
    replica.close();
    replica.join();
}

fn test_args(state: &Path, server_url: &str, database: &str, token_path: PathBuf) -> Args {
    Args {
        state: state.to_path_buf(),
        url: server_url.to_owned(),
        database: database.to_owned(),
        actor: "a".to_owned(),
        client: "a.c".to_owned(),
        opening: Opening {
            token_env: "KEEPER_TEST_UNUSED".to_owned(),
            token_file: Some(token_path),
            wait: Duration::from_millis(200),
            wait_given: true,
            threshold: None,
            part_bytes: None,
            cache_bytes: None,
        },
    }
}

/// Why a verb did not go is judged as its answer is: it is not told where it names a file that is left
/// out, and it is told as it is where it names another.
#[test]
fn an_error_that_names_a_file_left_out_is_not_told() {
    let server = FilesServer::new(DOMAIN);
    let replica = FilesReplica::new(Arc::clone(&server), "a", "a.c", Role::Owner);
    let root = server.create_drive("a", "main");
    server.create_file(
        "a",
        &root,
        "diary.md",
        &format!("sha256:{}", "0".repeat(64)),
        4,
    );
    let drive = keeper_files_api::ids::drive_key(DOMAIN, "main");
    let drive = keeper_ports::Unit::of(keeper_files::DRIVE_VARIABLE, &drive);
    replica.subscribe(drive).expect("the drive's rows");
    replica.pull();
    let state = TempDir::new().expect("state");
    let args = test_args(state.path(), "https://hq.example", DOMAIN, PathBuf::new());
    let door = keeper_private::Door::unread();
    let told = |why: &str| {
        let why = json!({"ok": false, "code": "storage", "error": why});
        let source = replica.source(DOMAIN);
        through(&args, &source, &door, &Command::Release, || Err(why)).expect_err("it failed")
    };
    assert_eq!(told("storage: main/diary.md is busy")["code"], "private");
    let other = told("storage: main/picture.png is busy");
    assert_eq!(other["code"], "storage", "{other}");
}

#[test]
fn a_domain_the_person_left_is_refused_locally_and_its_cache_goes() {
    let store = StandIn::start(DOMAIN);
    let server = FilesServer::new(DOMAIN);
    let replica = FilesReplica::new(Arc::clone(&server), "a", "a.c", Role::Editor);
    let state = TempDir::new().expect("state");
    let server_url = store.server_url();
    let trimmed_url = server_url.trim_end_matches('/');
    let layout = Layout::under(state.path());
    {
        let _files = Files::new(trimmed_url, replica.source(DOMAIN), None, &layout)
            .expect("seed files state");
    }
    seed_replica(state.path(), DOMAIN, "a.c");
    fs::create_dir_all(&layout.cache_dir).expect("create cache dir");
    fs::write(layout.cache_dir.join("x"), b"cached body").expect("write cached body");
    let index = ["search", "search-wal", "search-shm"]
        .map(|file| state.path().join(format!("{DOMAIN}.{file}")));
    for file in &index {
        fs::write(file, b"the text of every file").expect("write an index");
    }

    let token_dir = TempDir::new().expect("token dir");
    let token_path = write_token_file(token_dir.path(), store.token());

    store.set_listed(false);
    let args = Args {
        state: state.path().to_path_buf(),
        url: server_url.clone(),
        database: DOMAIN.to_owned(),
        actor: "a".to_owned(),
        client: "a.c".to_owned(),
        opening: Opening {
            token_env: "KEEPER_TEST_UNUSED".to_owned(),
            token_file: Some(token_path),
            wait: Duration::from_millis(200),
            wait_given: true,
            threshold: None,
            part_bytes: None,
            cache_bytes: None,
        },
    };

    let before = store.grant_requests().len();
    let answer = super::run(
        &args,
        &Command::Releases {
            after: "0".to_owned(),
            limit: 100,
        },
    );
    assert_eq!(answer["code"], json!("left"));
    assert_eq!(exit_code(&answer), 2);
    assert_eq!(
        answer["error"],
        json!(keeper_files_api::local::LEFT_SENTENCE)
    );
    assert!(!layout.cache_dir.exists());
    for file in &index {
        assert!(!file.exists(), "{}", file.display());
    }
    assert!(keeper_files::local::has_left(&layout, trimmed_url, DOMAIN));
    assert_eq!(store.grant_requests().len(), before);

    let second = super::run(
        &args,
        &Command::Releases {
            after: "0".to_owned(),
            limit: 100,
        },
    );
    assert_eq!(second["code"], json!("left"));
    assert_eq!(exit_code(&second), 2);
    assert_eq!(
        second["error"],
        json!(keeper_files_api::local::LEFT_SENTENCE)
    );
    assert_eq!(store.grant_requests().len(), before);

    store.set_listed(true);
    let rejoined = super::run(
        &args,
        &Command::Releases {
            after: "0".to_owned(),
            limit: 100,
        },
    );
    assert_ne!(rejoined["code"], json!("left"));
    assert!(!keeper_files::local::has_left(&layout, trimmed_url, DOMAIN));
}

/// A generated verb (`files ls`) takes the same gate as the hand-written ones:
/// once the domain is left it answers `left` without calling its mount.
#[tokio::test(flavor = "multi_thread")]
async fn a_generated_verb_on_a_left_domain_answers_left_without_the_server() {
    let store = StandIn::start(DOMAIN);
    let server = FilesServer::new(DOMAIN);
    let replica = FilesReplica::new(Arc::clone(&server), "a", "a.c", Role::Editor);
    let state = TempDir::new().expect("state");
    let server_url = store.server_url();
    let trimmed_url = server_url.trim_end_matches('/').to_owned();
    let layout = Layout::under(state.path());
    {
        let _files = Files::new(&trimmed_url, replica.source(DOMAIN), None, &layout)
            .expect("seed files state");
    }
    seed_replica(state.path(), DOMAIN, "a.c");
    fs::create_dir_all(&layout.cache_dir).expect("create cache dir");
    fs::write(layout.cache_dir.join("x"), b"cached body").expect("write cached body");
    let token_dir = TempDir::new().expect("token dir");
    let token_path = write_token_file(token_dir.path(), store.token());
    store.set_listed(false);

    let verbs: Vec<Verb> = crate::compose::linked()
        .into_iter()
        .map(Verb::linked)
        .collect();
    let matches = crate::root(&verbs)
        .try_get_matches_from([
            "keeper-cli",
            "files",
            "--state",
            "/x",
            "ls",
            "--drive",
            DRIVE,
        ])
        .expect("parse cli");
    let (_, module) = matches.subcommand().expect("the files module");
    let (word, vm) = module.subcommand().expect("a verb");
    let verb = verbs
        .iter()
        .find(|v| v.module == MODULE && v.word == word)
        .expect("ls is generated");
    let local = Local {
        state: state.path().to_path_buf(),
        url: Some(server_url.clone()),
        database: vec![DOMAIN.to_owned()],
        actor: vec!["a".to_owned()],
        client: vec!["a.c".to_owned()],
        worker: None,
        macos_evidence: false,
        kept: false,
    };
    let opening = || Opening {
        token_env: "KEEPER_TEST_UNUSED".to_owned(),
        token_file: Some(token_path.clone()),
        wait: Duration::from_millis(200),
        wait_given: true,
        threshold: None,
        part_bytes: None,
        cache_bytes: None,
    };
    for _ in 0..2 {
        let parsed = grammar::input(verb, vm).expect("input");
        let answer = generated(&local, opening(), verb, parsed, None).await;
        assert_eq!(answer["code"], json!("left"), "{answer}");
        assert_eq!(exit_code(&answer), 2);
        assert!(
            store.grant_requests().is_empty(),
            "the domain's mount was called"
        );
    }
    assert!(!layout.cache_dir.exists());
    assert!(keeper_files::local::has_left(&layout, &trimmed_url, DOMAIN));
}

#[test]
fn a_removed_device_keeps_its_copy() {
    let store = StandIn::start(DOMAIN);
    let server = FilesServer::new(DOMAIN);
    let replica = FilesReplica::new(Arc::clone(&server), "a", "a.c", Role::Editor);
    let state = TempDir::new().expect("state");
    let server_url = store.server_url();
    let trimmed_url = server_url.trim_end_matches('/');
    let layout = Layout::under(state.path());
    {
        let _files = Files::new(trimmed_url, replica.source(DOMAIN), None, &layout)
            .expect("seed files state");
    }
    seed_replica(state.path(), DOMAIN, "a.c");
    fs::create_dir_all(&layout.cache_dir).expect("create cache dir");
    let cached = layout.cache_dir.join("x");
    fs::write(&cached, b"cached body").expect("write cached body");

    let token_dir = TempDir::new().expect("token dir");
    let token_path = write_token_file(token_dir.path(), "wrong-token");

    let args = Args {
        state: state.path().to_path_buf(),
        url: server_url.clone(),
        database: DOMAIN.to_owned(),
        actor: "a".to_owned(),
        client: "a.c".to_owned(),
        opening: Opening {
            token_env: "KEEPER_TEST_UNUSED".to_owned(),
            token_file: Some(token_path),
            wait: Duration::from_millis(200),
            wait_given: true,
            threshold: None,
            part_bytes: None,
            cache_bytes: None,
        },
    };

    let answer = super::run(
        &args,
        &Command::Releases {
            after: "0".to_owned(),
            limit: 100,
        },
    );
    assert_ne!(answer["code"], json!("left"));
    assert!(!keeper_files::local::has_left(&layout, trimmed_url, DOMAIN));
    assert!(cached.is_file());
}
#[test]
fn unknown_discovery_kind_is_still_listed_and_not_left() {
    let store = StandIn::start(DOMAIN);
    store.set_listed_kind("future_kind");
    let state = TempDir::new().expect("state");
    let server_url = store.server_url();
    let trimmed_url = server_url.trim_end_matches('/');
    let layout = Layout::under(state.path());
    seed_replica(state.path(), DOMAIN, "a.c");
    fs::create_dir_all(&layout.cache_dir).expect("create cache dir");
    let cached = layout.cache_dir.join("keep");
    fs::write(&cached, b"cached body").expect("write cached body");

    let token_dir = TempDir::new().expect("token dir");
    let token_path = write_token_file(token_dir.path(), store.token());
    let args = test_args(state.path(), &server_url, DOMAIN, token_path);

    let answer = super::run(
        &args,
        &Command::Releases {
            after: "0".to_owned(),
            limit: 100,
        },
    );
    assert_ne!(answer["code"], json!("left"), "{answer}");
    assert_ne!(answer["code"], json!("not_found"), "{answer}");
    assert!(!keeper_files::local::has_left(&layout, trimmed_url, DOMAIN));
    assert!(cached.is_file());
    assert!(state.path().join(format!("{DOMAIN}.sqlite")).is_file());
}

#[test]
fn typo_domain_in_shared_state_returns_not_found_and_keeps_other_domain() {
    let store = StandIn::start(DOMAIN);
    let state = TempDir::new().expect("state");
    let server_url = store.server_url();
    let trimmed_url = server_url.trim_end_matches('/');
    let layout = Layout::under(state.path());
    seed_replica(state.path(), DOMAIN, "a.c");
    let local_store = keeper_files::local::LocalStore::open(&layout.local_db, trimmed_url, DOMAIN)
        .expect("local store");
    local_store.pin(DRIVE, "e1", 1).expect("pin");
    drop(local_store);
    fs::create_dir_all(&layout.cache_dir).expect("create cache dir");
    let cached = layout.cache_dir.join("x");
    fs::write(&cached, b"cached body").expect("write cached body");
    fs::write(&layout.queue_file, b"[]").expect("write queue");

    let token_dir = TempDir::new().expect("token dir");
    let token_path = write_token_file(token_dir.path(), store.token());
    let args = test_args(state.path(), &server_url, "typo", token_path);

    let answer = super::run(
        &args,
        &Command::Releases {
            after: "0".to_owned(),
            limit: 100,
        },
    );
    assert_eq!(answer["code"], json!("not_found"), "{answer}");
    assert_eq!(exit_code(&answer), 2);
    assert!(cached.is_file(), "other domain cache must remain");
    assert!(
        layout.queue_file.is_file(),
        "other domain queue must remain"
    );
    assert!(state.path().join(format!("{DOMAIN}.sqlite")).is_file());
    assert!(!state.path().join("typo.sqlite").exists());
    assert!(!keeper_files::local::has_left(&layout, trimmed_url, "typo"));
    assert!(!keeper_files::local::has_left(&layout, trimmed_url, DOMAIN));
}

#[test]
fn leaving_one_of_two_domains_fences_it_and_keeps_shared_state() {
    let store = StandIn::start(DOMAIN);
    let state = TempDir::new().expect("state");
    let server_url = store.server_url();
    let trimmed_url = server_url.trim_end_matches('/');
    let layout = Layout::under(state.path());
    seed_replica(state.path(), DOMAIN, "a.c");
    seed_replica(state.path(), "beta", "a.c");
    let alpha_store = keeper_files::local::LocalStore::open(&layout.local_db, trimmed_url, DOMAIN)
        .expect("alpha store");
    alpha_store.pin(DRIVE, "e1", 1).expect("pin alpha");
    drop(alpha_store);
    let beta_store = keeper_files::local::LocalStore::open(&layout.local_db, trimmed_url, "beta")
        .expect("beta store");
    beta_store.pin(DRIVE, "e2", 1).expect("pin beta");
    drop(beta_store);
    fs::create_dir_all(&layout.cache_dir).expect("create cache dir");
    let cached = layout.cache_dir.join("shared");
    fs::write(&cached, b"shared cache").expect("write cached");
    fs::write(&layout.queue_file, b"[]").expect("write queue");

    let token_dir = TempDir::new().expect("token dir");
    let token_path = write_token_file(token_dir.path(), store.token());
    store.set_listed(false);
    let args = test_args(state.path(), &server_url, DOMAIN, token_path);

    let answer = super::run(
        &args,
        &Command::Releases {
            after: "0".to_owned(),
            limit: 100,
        },
    );
    assert_eq!(answer["code"], json!("left"), "{answer}");
    assert!(keeper_files::local::has_left(&layout, trimmed_url, DOMAIN));
    assert!(!keeper_files::local::has_left(&layout, trimmed_url, "beta"));
    assert!(cached.is_file(), "shared cache must stay for beta");
    assert!(
        layout.queue_file.is_file(),
        "shared queue must stay for beta"
    );
    assert!(state.path().join("beta.sqlite").is_file());
    assert!(!state.path().join(format!("{DOMAIN}.sqlite")).exists());
    let beta_check = keeper_files::local::LocalStore::open(&layout.local_db, trimmed_url, "beta")
        .expect("beta store");
    assert_eq!(beta_check.pins(DRIVE).expect("beta pins").len(), 1);
}

#[test]
fn leaving_with_empty_outbox_removes_replica_and_sidecars() {
    let store = StandIn::start(DOMAIN);
    let state = TempDir::new().expect("state");
    let server_url = store.server_url();
    let trimmed_url = server_url.trim_end_matches('/');
    let layout = Layout::under(state.path());
    seed_replica(state.path(), DOMAIN, "a.c");
    let replica_file = state.path().join(format!("{DOMAIN}.sqlite"));
    let wal_file = state.path().join(format!("{DOMAIN}.sqlite-wal"));
    let shm_file = state.path().join(format!("{DOMAIN}.sqlite-shm"));
    assert!(replica_file.is_file());

    let token_dir = TempDir::new().expect("token dir");
    let token_path = write_token_file(token_dir.path(), store.token());
    store.set_listed(false);
    let args = test_args(state.path(), &server_url, DOMAIN, token_path);

    let answer = super::run(
        &args,
        &Command::Releases {
            after: "0".to_owned(),
            limit: 100,
        },
    );
    assert_eq!(answer["code"], json!("left"), "{answer}");
    assert!(keeper_files::local::has_left(&layout, trimmed_url, DOMAIN));
    assert!(!replica_file.exists(), "replica must be removed");
    assert!(!wal_file.exists(), "wal sidecar must be removed");
    assert!(!shm_file.exists(), "shm sidecar must be removed");
}

#[test]
fn leaving_with_pending_outbox_keeps_replica_copy() {
    let store = StandIn::start(DOMAIN);
    let state = TempDir::new().expect("state");
    let server_url = store.server_url();
    let trimmed_url = server_url.trim_end_matches('/');
    let layout = Layout::under(state.path());
    seed_replica_with_outbox(state.path(), DOMAIN, "a.c");
    let replica_file = state.path().join(format!("{DOMAIN}.sqlite"));
    assert!(replica_file.is_file());
    let index = state.path().join(format!("{DOMAIN}.search"));
    fs::write(&index, b"the text of every file").expect("write an index");

    let token_dir = TempDir::new().expect("token dir");
    let token_path = write_token_file(token_dir.path(), store.token());
    store.set_listed(false);
    let args = test_args(state.path(), &server_url, DOMAIN, token_path);

    let answer = super::run(
        &args,
        &Command::Releases {
            after: "0".to_owned(),
            limit: 100,
        },
    );
    assert_eq!(answer["code"], json!("left"), "{answer}");
    assert!(keeper_files::local::has_left(&layout, trimmed_url, DOMAIN));
    assert!(
        replica_file.is_file(),
        "replica with pending outbox commits must be kept"
    );
    assert!(!index.exists(), "the texts go all the same");
}

#[test]
fn left_domain_with_discovery_401_answers_left_locally_without_mount_call() {
    let store = StandIn::start(DOMAIN);
    let state = TempDir::new().expect("state");
    let server_url = store.server_url();
    let trimmed_url = server_url.trim_end_matches('/');
    let layout = Layout::under(state.path());
    keeper_files::local::fence_left(&layout, trimmed_url, DOMAIN).expect("mark left");
    assert!(keeper_files::local::has_left(&layout, trimmed_url, DOMAIN));

    let token_dir = TempDir::new().expect("token dir");
    let token_path = write_token_file(token_dir.path(), "wrong-token");
    let args = test_args(state.path(), &server_url, DOMAIN, token_path);

    let before = store.grant_requests().len();
    let answer = super::run(
        &args,
        &Command::Releases {
            after: "0".to_owned(),
            limit: 100,
        },
    );
    assert_eq!(answer["code"], json!("left"), "{answer}");
    assert_eq!(exit_code(&answer), 2);
    assert_eq!(
        answer["error"],
        json!(keeper_files_api::local::LEFT_SENTENCE)
    );
    assert_eq!(store.grant_requests().len(), before);
}

#[test]
fn fresh_state_for_unlisted_domain_returns_not_found_and_writes_nothing() {
    let store = StandIn::start(DOMAIN);
    store.set_listed(false);
    let state = TempDir::new().expect("state");
    let server_url = store.server_url();
    let layout = Layout::under(state.path());

    let token_dir = TempDir::new().expect("token dir");
    let token_path = write_token_file(token_dir.path(), store.token());
    let args = test_args(state.path(), &server_url, DOMAIN, token_path);

    let answer = super::run(
        &args,
        &Command::Releases {
            after: "0".to_owned(),
            limit: 100,
        },
    );
    assert_eq!(answer["code"], json!("not_found"), "{answer}");
    assert_eq!(exit_code(&answer), 2);
    assert!(!layout.local_db.exists());
    assert!(!layout.cache_dir.exists());
    assert!(!state.path().join(format!("{DOMAIN}.sqlite")).exists());
    assert_eq!(fs::read_dir(state.path()).expect("read state").count(), 0);
}

#[test]
fn proposal_sentence_resolves_proposer_display_name_with_id_fallback() {
    let answer = json!({
        "ok": true,
        "proposals": [
            {
                "proposal_id": "01J00000000000000000000001",
                "revision": "1",
                "status": "open",
                "proposer_actor": "tool:proposer-inbox"
            },
            {
                "proposal_id": "01J00000000000000000000002",
                "revision": "1",
                "status": "open",
                "proposer_actor": "tool:unnamed-proposer"
            }
        ]
    });
    let mut actors = std::collections::BTreeMap::new();
    actors.insert(
        "tool:proposer-inbox".to_owned(),
        "Inbox Triage Proposer".to_owned(),
    );
    let rendered = super::sentence_with_actors(&answer, &actors);
    assert!(
        rendered.contains("open\tInbox Triage Proposer"),
        "expected resolved display name, got:\n{rendered}"
    );
    assert!(
        rendered.contains("open\ttool:unnamed-proposer"),
        "expected bare id fallback, got:\n{rendered}"
    );
}

#[test]
fn cli_check_and_release_mode_gate_private_holds_and_filter_summaries() {
    use sha2::{Digest as _, Sha256};

    let state = TempDir::new().expect("state");
    let folder = TempDir::new().expect("folder");
    let server_url = "http://127.0.0.1:1";
    let layout = Layout::under(state.path());
    let token_dir = TempDir::new().expect("token dir");
    let token_path = write_token_file(token_dir.path(), "unused-offline-token");
    let args = test_args(state.path(), server_url, DOMAIN, token_path);

    // Seed real SyncularReplica schema (`files_head`, `files_entries`) and populate 205 private
    // files (exceeding the 200-line card page), 1 unread file, and 3 visible files.
    seed_pulled_replica(state.path(), DOMAIN, "a", "a.c", &["main"]);
    let drive_root = "01J0000000000000000000R00T";
    let drive_key = format!("{DOMAIN}/main");
    let priv_count = 205usize;
    let vis_count = 3usize;

    let cid = |bytes: &[u8]| format!("sha256:{:x}", Sha256::digest(bytes));
    let mut all_entries: Vec<(String, String, String, Vec<u8>, bool)> = Vec::new();
    for i in 0..priv_count {
        let name = format!("p-{i:03}.md");
        let id = format!("01J00000000000000000P{i:05}");
        let bytes = format!("---\ntags: [private]\n---\nsecret {i}\n").into_bytes();
        all_entries.push((id, name, cid(&bytes), bytes, true));
    }
    let unread_bytes = b"unread manifest text not on disk or in private db\n".to_vec();
    all_entries.push((
        "01J0000000000000000000000U".to_owned(),
        "p-unread.md".to_owned(),
        cid(&unread_bytes),
        unread_bytes,
        false,
    ));
    for i in 0..vis_count {
        let name = format!("z-vis-{i}.md");
        let id = format!("01J00000000000000000V{i:05}");
        let bytes = format!("visible file {i}\n").into_bytes();
        all_entries.push((id, name, cid(&bytes), bytes, true));
    }

    {
        let conn = rusqlite::Connection::open(state.path().join(format!("{DOMAIN}.sqlite")))
            .expect("open replica sqlite");
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, author_client, _syncular_version)
             VALUES (?1, ?1, '1', '01J000000000000000000000E1', 'sha256:0', ?2, 'a', 'a.c', 1)",
            rusqlite::params![
                DOMAIN,
                json!([{"name": "main", "root_id": drive_root}]).to_string()
            ],
        )
        .expect("seed files_head");
        conn.execute(
            "INSERT INTO files_entries
             (id, domain, drive_key, parent_id, name, name_fold, kind, content_id, size, media_type, mtime_ms, mode, revision, lifecycle, created_event_id, updated_event_id, updated_seq, author_actor, author_client, _syncular_version)
             VALUES (?1, ?2, ?3, ?1, 'main', 'main', 'dir', NULL, NULL, NULL, NULL, 'normal', '1', 'live', '01J000000000000000000000E1', '01J000000000000000000000E1', '1', 'a', 'a.c', 1)",
            rusqlite::params![drive_root, DOMAIN, drive_key],
        )
        .expect("seed root");
        for (id, name, content_id, bytes, _) in &all_entries {
            conn.execute(
                "INSERT INTO files_entries
                 (id, domain, drive_key, parent_id, name, name_fold, kind, content_id, size, media_type, mtime_ms, mode, revision, lifecycle, created_event_id, updated_event_id, updated_seq, author_actor, author_client, _syncular_version)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'file', ?7, ?8, 'text/markdown', 1000, 'normal', '1', 'live', '01J000000000000000000000E1', '01J000000000000000000000E1', '1', 'a', 'a.c', 1)",
                rusqlite::params![
                    id,
                    DOMAIN,
                    drive_key,
                    drive_root,
                    name,
                    name.to_ascii_lowercase(),
                    content_id,
                    bytes.len() as i64
                ],
            )
            .expect("seed entry");
        }
    }

    // Write intact original files and stage them into the content cache for private + visible
    // entries (skipping p-unread.md so it stays unread), then bind the folder via CLI so
    // files.sqlite + private.db judge all 208 intact files.
    let cache = keeper_files::cache::Cache::open(&layout.cache_dir).expect("cache");
    for (_, name, content_id, bytes, write_original) in &all_entries {
        if *write_original {
            fs::write(folder.path().join(name), bytes).expect("write original");
            let cached = cache.path(content_id).expect("cache path");
            fs::write(cached, bytes).expect("stage cache");
        }
    }
    let bound = super::run(
        &args,
        &Command::Folder {
            drive: "main".to_owned(),
            folder: folder.path().to_path_buf(),
        },
    );
    assert_eq!(bound["ok"], json!(true), "{bound}");
    // Second command lets keeper-private judge every intact file in the now-bound folder into
    // `private.db` before we damage them for the post-stop hold state.
    let pinned = super::run(
        &args,
        &Command::Pin {
            at: Where {
                drive: Some("main".to_owned()),
                path: None,
                entry: None,
            },
            rule: vec!["**".to_owned()],
        },
    );
    assert_eq!(pinned["ok"], json!(true), "{pinned}");
    // One call judges for a quarter of a second, and what is not judged is not shown: a busy
    // machine takes more calls for them all.
    let judged = || {
        let db = rusqlite::Connection::open(state.path().join("private.db"));
        let count = |db: rusqlite::Connection| {
            db.query_row("SELECT count(*) FROM judged", [], |row| {
                row.get::<_, usize>(0)
            })
        };
        db.and_then(count).unwrap_or(0)
    };
    let until = std::time::Instant::now() + Duration::from_secs(60);
    while judged() < priv_count + vis_count {
        assert!(std::time::Instant::now() < until, "{} judged", judged());
        let again = Command::Check {
            drive: "main".to_owned(),
            path: None,
            choose: None,
        };
        assert_eq!(super::run(&args, &again)["ok"], json!(true));
    }

    // Now seed held rows directly into `files.sqlite` (as after an unclean stop that finished
    // walking the folder): 205 private Differs, 1 unread Differs, 3 visible Differs, and 1
    // local-only stray file carrying `#private`.
    fs::write(
        folder.path().join("z-stray-private.md"),
        b"local #private stray\n",
    )
    .expect("write stray private");
    let sample_file = |path: &Path| -> (u64, i128, u64) {
        let md = fs::symlink_metadata(path).expect("metadata");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            let mtime_ns = i128::from(md.mtime()) * 1_000_000_000 + i128::from(md.mtime_nsec());
            (md.len(), mtime_ns, md.ino())
        }
        #[cfg(not(unix))]
        {
            let mtime_ns = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| i128::try_from(d.as_nanos()).unwrap_or(i128::MAX));
            (md.len(), mtime_ns, 0)
        }
    };
    {
        let conn = rusqlite::Connection::open(&layout.local_db).expect("open files.sqlite");
        let insert_hold = |entry_id: Option<&str>, path: &str, why: &str, content: &str| {
            let full = folder.path().join(path);
            let (size, mtime_ns, inode) = sample_file(&full);
            conn.execute(
                "INSERT OR REPLACE INTO held
                 (server, domain, drive, path, entry_id, why, content_id, size_bytes, mtime_ns, inode, failed)
                 VALUES (?1, ?2, 'main', ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL)",
                rusqlite::params![
                    server_url,
                    DOMAIN,
                    path,
                    entry_id,
                    why,
                    content,
                    size as i64,
                    mtime_ns.to_string(),
                    inode.to_string(),
                ],
            )
            .expect("insert hold");
        };
        for (id, name, _, _, write_original) in &all_entries {
            if !*write_original {
                fs::write(folder.path().join(name), b"local unread copy\n").expect("write unread");
            } else if name.starts_with("p-") {
                fs::write(
                    folder.path().join(name),
                    format!("---\ntags: [private]\n---\nmodified {name}\n"),
                )
                .expect("modify private");
            } else {
                fs::write(folder.path().join(name), format!("modified {name}\n"))
                    .expect("modify visible");
            }
            let disk = fs::read(folder.path().join(name)).expect("read disk");
            insert_hold(Some(id.as_str()), name, "\"differs\"", &cid(&disk));
        }
        let stray_bytes = fs::read(folder.path().join("z-stray-private.md")).expect("stray");
        insert_hold(None, "z-stray-private.md", "\"stray\"", &cid(&stray_bytes));
    }

    // 1. ReleaseMode (`card.held`) and Check (`held`) both filter hidden holds BEFORE counts,
    // choiceToken, and 200-line truncation.
    let rm = super::run(
        &args,
        &Command::ReleaseMode {
            drive: "main".to_owned(),
            mode: None,
            slot: None,
            ttl_ms: None,
        },
    );
    assert_eq!(rm["ok"], json!(true), "{rm}");
    let chk = super::run(
        &args,
        &Command::Check {
            drive: "main".to_owned(),
            path: None,
            choose: None,
        },
    );
    assert_eq!(chk["ok"], json!(true), "{chk}");
    let rm_held = &rm["card"]["held"];
    let chk_held = &chk["held"];
    assert_eq!(
        rm_held, chk_held,
        "ReleaseMode card.held and Check held must match"
    );
    assert_eq!(
        chk_held["toCheck"],
        json!(vis_count),
        "private/unread/stray-private holds must not be counted in toCheck: {chk_held}"
    );
    let shown: Vec<&str> = chk_held["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .filter_map(|line| line["path"].as_str())
        .collect();
    assert_eq!(
        shown,
        vec!["z-vis-0.md", "z-vis-1.md", "z-vis-2.md"],
        "visible holds past >200 private holds must appear and hidden holds must be omitted"
    );

    // 2. Named Check --choose on private, unread, and stray-private files is refused with
    // `private` and mutates nothing.
    for hidden_path in ["p-000.md", "p-unread.md", "z-stray-private.md"] {
        let refused = super::run(
            &args,
            &Command::Check {
                drive: "main".to_owned(),
                path: Some(hidden_path.to_owned()),
                choose: Some(CheckArg::Theirs),
            },
        );
        assert_eq!(refused["ok"], json!(false), "{hidden_path}: {refused}");
        assert_eq!(
            refused["code"],
            json!(keeper_private::CODE),
            "{hidden_path}: {refused}"
        );
    }
    assert!(
        folder.path().join("z-stray-private.md").exists(),
        "refused stray-private file must stay on disk"
    );

    // 3. Bulk Check --choose mutates ONLY visible holds, reports chosen == vis_count, and leaves
    // all private/unread/stray-private holds untouched in SQLite and on disk.
    let bulk = super::run(
        &args,
        &Command::Check {
            drive: "main".to_owned(),
            path: None,
            choose: Some(CheckArg::Theirs),
        },
    );
    assert_eq!(bulk["ok"], json!(true), "{bulk}");
    assert_eq!(
        bulk["chosen"],
        json!(vis_count),
        "bulk choose must count ONLY visible holds: {bulk}"
    );
    assert_eq!(bulk["held"]["toCheck"], json!(0));
    assert_eq!(bulk["held"]["coming"], json!(vis_count));
    assert!(folder.path().join("z-stray-private.md").exists());
    let conn = rusqlite::Connection::open(&layout.local_db).expect("check db");
    let untouched_private: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM held WHERE path LIKE 'p-%' AND why = '\"differs\"'",
            [],
            |r| r.get(0),
        )
        .expect("count untouched private");
    assert_eq!(
        untouched_private as usize,
        priv_count + 1,
        "all private and unread holds must stay untouched"
    );
    let stray_still: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM held WHERE path = 'z-stray-private.md' AND why = '\"stray\"'",
            [],
            |r| r.get(0),
        )
        .expect("count stray");
    assert_eq!(stray_still, 1, "stray-private hold must stay untouched");
}

#[test]
fn cli_check_and_release_mode_filter_card_stats_flushed_and_round() {
    use sha2::{Digest as _, Sha256};

    let state = TempDir::new().expect("state");
    let folder = TempDir::new().expect("folder");
    let token_file = state.path().join("tok");
    fs::write(&token_file, "test-token\n").expect("write token");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&token_file, fs::Permissions::from_mode(0o600)).expect("chmod");
    }

    let server_url = "http://127.0.0.1:1";
    let args = Args {
        state: state.path().to_path_buf(),
        url: server_url.to_owned(),
        database: DOMAIN.to_owned(),
        actor: "a".to_owned(),
        client: "a.c".to_owned(),
        opening: Opening::with_file(token_file, Duration::from_millis(50)),
    };
    let layout = Layout::under(&args.state);

    seed_pulled_replica(state.path(), DOMAIN, "a", "a.c", &["main"]);
    let drive_root = "01J0000000000000000000R00T";
    let drive_key = format!("{DOMAIN}/main");
    let cid = |bytes: &[u8]| format!("sha256:{:x}", Sha256::digest(bytes));

    let p0_bytes = b"---\ntags: [private]\n---\nprivate zero\n".to_vec();
    let p1_bytes = b"---\ntags: [private]\n---\nprivate one remote only\n".to_vec();
    let unread_bytes = b"unread manifest bytes never cached\n".to_vec();
    let turned_bytes = b"was public in manifest\n".to_vec();
    let vis0_bytes = b"visible zero ok\n".to_vec(); // 16 bytes
    let vis1_bytes = b"visible one remote only\n".to_vec();

    let entries = vec![
        (
            "01J00000000000000000000P00",
            "p-000.md",
            cid(&p0_bytes),
            p0_bytes.clone(),
            true,
        ),
        (
            "01J00000000000000000000P01",
            "p-001.md",
            cid(&p1_bytes),
            p1_bytes.clone(),
            true,
        ),
        (
            "01J0000000000000000000000U",
            "p-unread.md",
            cid(&unread_bytes),
            unread_bytes.clone(),
            false,
        ),
        (
            "01J00000000000000000000T00",
            "z-turned-priv.md",
            cid(&turned_bytes),
            turned_bytes.clone(),
            true,
        ),
        (
            "01J00000000000000000000V00",
            "z-vis-0.md",
            cid(&vis0_bytes),
            vis0_bytes.clone(),
            true,
        ),
        (
            "01J00000000000000000000V01",
            "z-vis-1.md",
            cid(&vis1_bytes),
            vis1_bytes.clone(),
            false,
        ),
    ];

    {
        let conn = rusqlite::Connection::open(state.path().join(format!("{DOMAIN}.sqlite")))
            .expect("open replica sqlite");
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, author_client, _syncular_version)
             VALUES (?1, ?1, '1', '01J000000000000000000000E1', 'sha256:0', ?2, 'a', 'a.c', 1)",
            rusqlite::params![
                DOMAIN,
                json!([{"name": "main", "root_id": drive_root}]).to_string()
            ],
        )
        .expect("seed files_head");
        conn.execute(
            "INSERT INTO files_entries
             (id, domain, drive_key, parent_id, name, name_fold, kind, content_id, size, media_type, mtime_ms, mode, revision, lifecycle, created_event_id, updated_event_id, updated_seq, author_actor, author_client, _syncular_version)
             VALUES (?1, ?2, ?3, ?1, 'main', 'main', 'dir', NULL, NULL, NULL, NULL, 'normal', '1', 'live', '01J000000000000000000000E1', '01J000000000000000000000E1', '1', 'a', 'a.c', 1)",
            rusqlite::params![drive_root, DOMAIN, drive_key],
        )
        .expect("seed root");
        for (id, name, content_id, bytes, _) in &entries {
            conn.execute(
                "INSERT INTO files_entries
                 (id, domain, drive_key, parent_id, name, name_fold, kind, content_id, size, media_type, mtime_ms, mode, revision, lifecycle, created_event_id, updated_event_id, updated_seq, author_actor, author_client, _syncular_version)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'file', ?7, ?8, 'text/markdown', 1000, 'normal', '1', 'live', '01J000000000000000000000E1', '01J000000000000000000000E1', '1', 'a', 'a.c', 1)",
                rusqlite::params![
                    id,
                    DOMAIN,
                    drive_key,
                    drive_root,
                    name,
                    name.to_ascii_lowercase(),
                    content_id,
                    bytes.len() as i64
                ],
            )
            .expect("seed entry");
        }
    }

    // Stage cache for entries that should be judged into private.db; keep p-unread.md uncached
    // (stays unread), and stage z-vis-1.md into cache too ONLY after judging? No — stage z-vis-1.md
    // so keeper-private judges it open, then remove z-vis-1.md and p-001.md from cache so
    // `on_round()` fails offline trying to fetch them and emits them into `round.pins[..].failed`.
    let cache = keeper_files::cache::Cache::open(&layout.cache_dir).expect("cache");
    for (_, _, content_id, bytes, stage) in &entries {
        if *stage {
            fs::write(cache.path(content_id).expect("cache path"), bytes).expect("stage cache");
        }
    }
    fs::write(
        cache.path(&cid(&vis1_bytes)).expect("vis1 cache"),
        &vis1_bytes,
    )
    .expect("stage vis1");

    // Materialize local disk files for p-000.md, p-unread.md, z-turned-priv.md, z-vis-0.md.
    fs::write(folder.path().join("p-000.md"), &p0_bytes).expect("write p0");
    fs::write(folder.path().join("p-unread.md"), b"local unread bytes\n").expect("write unread");
    fs::write(folder.path().join("z-turned-priv.md"), &turned_bytes).expect("write turned");
    fs::write(folder.path().join("z-vis-0.md"), &vis0_bytes).expect("write vis0");

    let bound = super::run(
        &args,
        &Command::Folder {
            drive: "main".to_owned(),
            folder: folder.path().to_path_buf(),
        },
    );
    assert_eq!(bound["ok"], json!(true), "{bound}");

    // Warm `private.db` judgments via a read-only ReleaseMode pass while p-001 and z-vis-1 are
    // cached, then remove p-001 and z-vis-1 from the cache so `on_round()` cannot materialize them
    // offline and records them in `round.pins`.
    let warmed = super::run(
        &args,
        &Command::ReleaseMode {
            drive: "main".to_owned(),
            mode: None,
            slot: None,
            ttl_ms: None,
        },
    );
    assert_eq!(warmed["ok"], json!(true), "{warmed}");
    let _ = fs::remove_file(cache.path(&cid(&p1_bytes)).expect("p1 path"));
    let _ = fs::remove_file(cache.path(&cid(&vis1_bytes)).expect("vis1 path"));

    // Now tag `z-turned-priv.md` as private solely on disk.
    fs::write(
        folder.path().join("z-turned-priv.md"),
        b"---\ntags: [private]\n---\nnow private on disk\n",
    )
    .expect("overwrite turned private");

    // Seed materialized + pins rows in files.sqlite covering private, unread, turned-private, and
    // visible entries.
    {
        let conn = rusqlite::Connection::open(&layout.local_db).expect("open files.sqlite");
        for (id, _, content_id, bytes, _) in [
            &entries[0], // p-000.md
            &entries[2], // p-unread.md
            &entries[3], // z-turned-priv.md
            &entries[4], // z-vis-0.md (16 bytes)
        ] {
            conn.execute(
                "INSERT OR REPLACE INTO materialized
                 (server, domain, entry_id, drive, content_id, revision, at_ms, last_used_ms, synced_at_ms, local_origin, pinned, release_at_ms, size_bytes, fetch_tmp, fetch_done)
                 VALUES (?1, ?2, ?3, 'main', ?4, '1', 1000, 1000, 1000, 0, 1, NULL, ?5, NULL, NULL)",
                rusqlite::params![server_url, DOMAIN, id, content_id, bytes.len() as i64],
            )
            .expect("insert materialized");
        }
        // Pin all 6 entries individually (including p-001.md and z-vis-1.md which lack local
        // bytes so `on_round()` tries to fetch them and reports them in `round.pins`).
        for (id, _, _, _, _) in &entries {
            conn.execute(
                "INSERT OR REPLACE INTO pins (server, domain, entry_id, drive, at_ms)
                 VALUES (?1, ?2, ?3, 'main', 1000)",
                rusqlite::params![server_url, DOMAIN, id],
            )
            .expect("insert pin");
        }
    }

    // Enqueue two offline puts directly via Files::put: first a local-only `.md` carrying `#private`
    // with an ordinary filename (no manifest entry), then a visible `.md`.
    let staged_priv = state.path().join("queued-local-priv.md");
    let staged_vis = state.path().join("queued-local-vis.md");
    fs::write(&staged_priv, b"ordinary name #private body\n").expect("write queued priv");
    fs::write(&staged_vis, b"ordinary visible queued body\n").expect("write queued vis");
    let (priv_req_id, priv_entry_id, priv_cid, vis_req_id) = {
        let source = super::open(&args, "test-token", &[]).expect("open source");
        let files = super::files_over(server_url, &source, None, &layout, &args.state, None)
            .expect("files_over");
        let p = files
            .put(
                &staged_priv,
                &Target::Path {
                    drive: "main".to_owned(),
                    path: "queued-local-priv.md".to_owned(),
                },
                &mut |_| {},
            )
            .expect("queue priv");
        let v = files
            .put(
                &staged_vis,
                &Target::Path {
                    drive: "main".to_owned(),
                    path: "queued-local-vis.md".to_owned(),
                },
                &mut |_| {},
            )
            .expect("queue vis");
        source.replica.close();
        source.replica.join();
        (p.request_id, p.entry_id, p.content_id, v.request_id)
    };

    // 1. ReleaseMode must leave the counts out of the card AND filter `flushed` so
    // private/unread/turned-private items never leak.
    let rm = super::run(
        &args,
        &Command::ReleaseMode {
            drive: "main".to_owned(),
            mode: None,
            slot: None,
            ttl_ms: None,
        },
    );
    assert_eq!(rm["ok"], json!(true), "{rm}");
    for counted in ["materialized", "materializedBytes", "pinned"] {
        assert!(
            rm["card"].get(counted).is_none(),
            "{counted} counts files that a program is told nothing of: {rm}"
        );
    }
    let rm_flushed = rm["flushed"].to_string();
    assert!(
        !rm_flushed.contains(&priv_req_id)
            && !rm_flushed.contains(&priv_entry_id)
            && !rm_flushed.contains(&priv_cid),
        "ReleaseMode flushed must not leak locally-private queued put: {rm}"
    );

    // 2. Remove the locally-private queued source so the next flush drops it as SourceGone and
    // proceeds to report the visible queued put; run `Check` so `on_round()` also runs.
    fs::remove_file(&staged_priv).expect("remove queued priv source");
    let chk = super::run(
        &args,
        &Command::Check {
            drive: "main".to_owned(),
            path: None,
            choose: None,
        },
    );
    assert_eq!(chk["ok"], json!(true), "{chk}");
    let chk_flushed_ids: Vec<&str> = chk["flushed"]
        .as_array()
        .expect("flushed array")
        .iter()
        .filter_map(|item| item["request_id"].as_str())
        .collect();
    assert!(
        chk_flushed_ids.contains(&vis_req_id.as_str()),
        "visible queued put must appear in Check flushed: {chk}"
    );
    let chk_flushed_text = chk["flushed"].to_string();
    assert!(
        !chk_flushed_text.contains(&priv_req_id)
            && !chk_flushed_text.contains(&priv_entry_id)
            && !chk_flushed_text.contains(&priv_cid),
        "Check flushed must not leak dropped locally-private queued put: {chk}"
    );

    assert!(
        chk.get("round").is_none(),
        "what a round did is told to nobody: {chk}"
    );
}

/// A save that waited goes on as a conflict copy, or its file is made again, under a request of
/// its own: whoever could be told of it before hears what became of it. The door has read the
/// deleted file while it was there: of one that nobody read, nobody can tell what was in it.
#[test]
fn a_save_that_became_a_copy_or_was_made_again_is_told() {
    for (is_gone, outcome) in [(false, "conflict_copy"), (true, "recreated")] {
        let world = World::new();
        let (first, theirs, mine) = (b"first\n", b"theirs, sent first\n", b"what waited here\n");
        let sized = |bytes: &[u8]| (world.store.seed(bytes), bytes.len() as u64);
        let (content, size) = sized(first);
        let folder = &world.folder_a;
        let id = world
            .server
            .create_file("owner", folder, "plan.md", &content, size);
        let dev = person(&world, "ed", "ed.1", Role::Editor);
        let mut args = test_args(dev.dir.path(), SERVER_URL, DOMAIN, PathBuf::new());
        (args.actor, args.client) = ("ed".to_owned(), "ed.1".to_owned());
        let source = dev.replica.source(DOMAIN);
        let route = || Some(transfer(&world, dev.dir.path()));
        if is_gone {
            let door = open_door(&args, SERVER_URL, &source, route());
            let seen = json!({ "flushed": [id] });
            door.read_sent(SERVER_URL, &source, &seen).expect("read");
        }
        let at = Target::Entry(id.clone());
        dev.files.get(&at, &mut |_| {}).expect("read");
        dev.replica.set_online(false);
        world.store.set_reachable(false);
        let from = write_local(dev.dir.path(), "mine.md", mine);
        let put = dev.files.put(&from, &at, &mut |_| {}).expect("it waits");
        if is_gone {
            world.server.delete_entry("owner", &id);
        } else {
            let (content, size) = sized(theirs);
            world.server.replace_file("owner", &id, &content, size);
        }
        world.store.set_reachable(true);
        dev.replica.set_online(true);
        dev.replica.pull();
        let check = Command::Check {
            drive: DRIVE.to_owned(),
            path: None,
            choose: None,
        };
        let told = super::run_opened(&args, SERVER_URL, &source, route(), &dev.files, &check);
        let told = told.expect("answered");
        let flushed = told["flushed"].as_array().expect("a list");
        assert_eq!(flushed.len(), 1, "{outcome}: {told}");
        assert_eq!(flushed[0]["outcome"], outcome, "{told}");
        assert_ne!(flushed[0]["request_id"], put.request_id.as_str(), "{told}");
        assert!(dev.files.pending().expect("queue").is_empty(), "{told}");
    }
}

#[test]
fn cli_check_and_release_mode_sanitize_restricted_flush_and_round_errors() {
    use sha2::{Digest as _, Sha256};

    let state = TempDir::new().expect("state");
    let folder = TempDir::new().expect("folder");
    let token_file = state.path().join("tok");
    fs::write(&token_file, "test-token\n").expect("write token");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&token_file, fs::Permissions::from_mode(0o600)).expect("chmod");
    }

    let server_url = "http://127.0.0.1:1";
    // Trailing space in queued `planned_name` makes `conflict_copy_name`'s `admit_name` fail,
    // deterministically triggering `FilesError::Storage("no free conflict name for secret-diary.md ")`
    // during offline flush when a `conflict` receipt is already recorded in `files_receipts`.
    let client_id = "a.c";
    let args = Args {
        state: state.path().to_path_buf(),
        url: server_url.to_owned(),
        database: DOMAIN.to_owned(),
        actor: "a".to_owned(),
        client: client_id.to_owned(),
        opening: Opening::with_file(token_file, Duration::from_millis(50)),
    };
    let layout = Layout::under(&args.state);

    seed_pulled_replica(state.path(), DOMAIN, "a", client_id, &["main"]);
    let drive_root = "01J0000000000000000000R00T";
    let drive_key = format!("{DOMAIN}/main");
    let secret_id = "01J00000000000000000SECRET";
    let broken_priv_id = "01J00000000000000000BROKEN";
    let missing_parent_id = "01J00000000000000000NOPRNT";
    let req_id = "01J0000000000000000000REQ1";
    let secret_bytes = b"---\ntags: [private]\n---\nmy secret diary\n";
    let secret_cid = format!("sha256:{:x}", Sha256::digest(secret_bytes));

    {
        let conn = rusqlite::Connection::open(state.path().join(format!("{DOMAIN}.sqlite")))
            .expect("open replica sqlite");
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, author_client, _syncular_version)
             VALUES (?1, ?1, '1', '01J000000000000000000000E1', 'sha256:0', ?2, 'a', ?3, 1)",
            rusqlite::params![
                DOMAIN,
                json!([{"name": "main", "root_id": drive_root}]).to_string(),
                client_id,
            ],
        )
        .expect("seed files_head");
        conn.execute(
            "INSERT INTO files_entries
             (id, domain, drive_key, parent_id, name, name_fold, kind, content_id, size, media_type, mtime_ms, mode, revision, lifecycle, created_event_id, updated_event_id, updated_seq, author_actor, author_client, _syncular_version)
             VALUES (?1, ?2, ?3, ?1, 'main', 'main', 'dir', NULL, NULL, NULL, NULL, 'normal', '1', 'live', '01J000000000000000000000E1', '01J000000000000000000000E1', '1', 'a', ?4, 1)",
            rusqlite::params![drive_root, DOMAIN, drive_key, client_id],
        )
        .expect("seed root");
        conn.execute(
            "INSERT INTO files_entries
             (id, domain, drive_key, parent_id, name, name_fold, kind, content_id, size, media_type, mtime_ms, mode, revision, lifecycle, created_event_id, updated_event_id, updated_seq, author_actor, author_client, _syncular_version)
             VALUES (?1, ?2, ?3, ?4, 'secret-diary.md', 'secret-diary.md', 'file', ?5, ?6, 'text/markdown', 1000, 'normal', '2', 'live', '01J000000000000000000000E1', '01J000000000000000000000E1', '1', 'a', ?7, 1)",
            rusqlite::params![
                secret_id,
                DOMAIN,
                drive_key,
                drive_root,
                secret_cid,
                secret_bytes.len() as i64,
                client_id,
            ],
        )
        .expect("seed secret");
        // Seed a hidden pinned entry with a broken parent_id so `on_round()` -> `sync_pins()` ->
        // `path_of()` fails with a `Row` error naming `broken_priv_id` / `missing_parent_id`.
        conn.execute(
            "INSERT INTO files_entries
             (id, domain, drive_key, parent_id, name, name_fold, kind, content_id, size, media_type, mtime_ms, mode, revision, lifecycle, created_event_id, updated_event_id, updated_seq, author_actor, author_client, _syncular_version)
             VALUES (?1, ?2, ?3, ?4, 'broken-secret.md', 'broken-secret.md', 'file', ?5, ?6, 'text/markdown', 1000, 'normal', '1', 'live', '01J000000000000000000000E1', '01J000000000000000000000E1', '1', 'a', ?7, 1)",
            rusqlite::params![
                broken_priv_id,
                DOMAIN,
                drive_key,
                missing_parent_id,
                secret_cid,
                secret_bytes.len() as i64,
                client_id,
            ],
        )
        .expect("seed broken secret");
        let scope = keeper_files::client_scope("a", client_id);
        let receipt_id = format!("files.put/{req_id}/{scope}");
        conn.execute(
            "INSERT INTO files_receipts
             (id, client_scope, descriptor, request_id, request_digest, outcome, reason, event_id, seq, detail, recorded_at_ms, author_actor, author_client, _syncular_version)
             VALUES (?1, ?2, 'files.put', ?3, 'sha256:0', 'conflict', 'files.conflict', NULL, NULL, '{}', 1000, 'a', ?4, 1)",
            rusqlite::params![receipt_id, scope, req_id, client_id],
        )
        .expect("seed conflict receipt");
    }

    let cache = keeper_files::cache::Cache::open(&layout.cache_dir).expect("cache");
    fs::write(cache.path(&secret_cid).expect("cache path"), secret_bytes).expect("stage cache");

    let bound = super::run(
        &args,
        &Command::Folder {
            drive: "main".to_owned(),
            folder: folder.path().to_path_buf(),
        },
    );
    assert_eq!(bound["ok"], json!(true), "{bound}");

    // Seed pin for `broken_priv_id` so `on_round()` hits `path_of()` error naming hidden IDs.
    {
        let conn = rusqlite::Connection::open(&layout.local_db).expect("open files.sqlite");
        conn.execute(
            "INSERT OR REPLACE INTO pins (server, domain, entry_id, drive, at_ms)
             VALUES (?1, ?2, ?3, 'main', 1000)",
            rusqlite::params![server_url, DOMAIN, broken_priv_id],
        )
        .expect("seed broken pin");
    }

    // Write queued put with `body: null` matching the pre-seeded conflict receipt.
    let queue_json = json!([
        {
            "request_id": req_id,
            "drive": "main",
            "op": {
                "op": "replace",
                "entry_id": secret_id,
                "expected_revision": "1",
                "parent_id": drive_root,
                "name": "secret-diary.md "
            },
            "content_id": secret_cid,
            "size": secret_bytes.len(),
            "mtime_ms": 1000,
            "body": null,
            "domain": DOMAIN,
            "membership": 0
        }
    ]);
    fs::write(&layout.queue_file, queue_json.to_string()).expect("write queue");

    let chk = super::run(
        &args,
        &Command::Check {
            drive: "main".to_owned(),
            path: None,
            choose: None,
        },
    );
    assert_eq!(chk["ok"], json!(true), "{chk}");
    assert_eq!(
        chk["round_error"]["code"],
        json!("row"),
        "Check should report sanitized row round_error: {chk}"
    );
    let chk_text = chk.to_string();
    for forbidden in [
        "secret-diary",
        "broken-secret.md",
        secret_id,
        broken_priv_id,
        missing_parent_id,
        req_id,
    ] {
        assert!(
            !chk_text.contains(forbidden),
            "Check round_error leaked {forbidden}: {chk}"
        );
    }

    // Also prove Check --choose's second `on_round()` error (returned directly from `answer_with`)
    // never leaks hidden entry IDs.
    let choose_err = super::run(
        &args,
        &Command::Check {
            drive: "main".to_owned(),
            path: None,
            choose: Some(CheckArg::Theirs),
        },
    );
    assert_eq!(choose_err["ok"], json!(false), "{choose_err}");
    assert_eq!(choose_err["code"], json!("row"), "{choose_err}");
    let choose_err_text = choose_err.to_string();
    for forbidden in [broken_priv_id, missing_parent_id, "broken-secret.md"] {
        assert!(
            !choose_err_text.contains(forbidden),
            "Check --choose second on_round() error leaked {forbidden}: {choose_err}"
        );
    }

    // Also prove CLI `flush_error` (via live FilesServer + `run_opened`) sanitizes `put.rs:2103`
    // `Storage("no free conflict name for secret-diary\0.md")` on ReleaseMode and Check.
    let state2 = TempDir::new().expect("state2");
    let server2 = FilesServer::new(DOMAIN);
    server2.set_objects(|_| true);
    let root2 = server2.create_drive("owner", "main");
    let sec_v1 = b"---\ntags: [private]\n---\ncli diary v1\n";
    let sec_v2 = b"---\ntags: [private]\n---\ncli diary v2\n";
    let sec_v1_cid = format!("sha256:{:x}", Sha256::digest(sec_v1));
    let sec_v2_cid = format!("sha256:{:x}", Sha256::digest(sec_v2));
    let sec_id2 = server2.create_file(
        "owner",
        &root2,
        "secret-diary.md",
        &sec_v1_cid,
        sec_v1.len() as u64,
    );
    let replica2 = FilesReplica::new(Arc::clone(&server2), "a", "a.c", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "a", "a.c") {
        replica2.subscribe(unit).expect("subscribe");
    }
    replica2.pull();
    let layout2 = Layout::under(state2.path());
    let source2 = replica2.source(DOMAIN);
    let files2 = super::files_over(SERVER_URL, &source2, None, &layout2, state2.path(), None)
        .expect("files2");
    files2.subscribe_drives().expect("drives");
    replica2.pull();
    files2.stage_bytes(sec_v1).expect("stage v1");
    files2.stage_bytes(sec_v2).expect("stage v2");
    server2.replace_file("owner", &sec_id2, &sec_v2_cid, sec_v2.len() as u64);
    replica2.pull();

    let flush_req_id = "01J00000000000000000000CF2";
    let queue2 = json!([
        {
            "request_id": flush_req_id,
            "drive": "main",
            "op": {
                "op": "replace",
                "entry_id": sec_id2,
                "expected_revision": "1",
                "parent_id": root2,
                "name": "secret-diary\u{0000}.md"
            },
            "content_id": sec_v1_cid,
            "size": sec_v1.len(),
            "mtime_ms": 1000,
            "body": null,
            "written": true,
            "domain": DOMAIN,
            "membership": 0
        }
    ]);
    fs::write(&layout2.queue_file, queue2.to_string()).expect("write queue2");
    let args2 = Args {
        state: state2.path().to_path_buf(),
        url: SERVER_URL.to_owned(),
        database: DOMAIN.to_owned(),
        actor: "a".to_owned(),
        client: "a.c".to_owned(),
        opening: Opening::with_file(state2.path().join("tok"), Duration::from_millis(50)),
    };
    let rm2 = super::run_opened(
        &args2,
        SERVER_URL,
        &source2,
        None,
        &files2,
        &Command::ReleaseMode {
            drive: "main".to_owned(),
            mode: None,
            slot: None,
            ttl_ms: None,
        },
    )
    .expect("run_opened ReleaseMode");
    assert_eq!(
        rm2["flush_error"]["code"],
        json!("storage"),
        "CLI ReleaseMode must report sanitized storage flush_error: {rm2}"
    );
    let rm2_text = rm2.to_string();
    for forbidden in ["secret-diary", sec_id2.as_str(), flush_req_id] {
        assert!(
            !rm2_text.contains(forbidden),
            "CLI ReleaseMode flush_error leaked {forbidden}: {rm2}"
        );
    }
}

#[tokio::test]
async fn shut_call_public_mkdir_sanitizes_unrelated_hidden_flush_and_round_errors() {
    use keeper_runtime::Relayed;
    use keeper_runtime_api::Door as WireDoor;
    use sha2::{Digest as _, Sha256};

    let state = TempDir::new().expect("state");
    let folder = TempDir::new().expect("folder");
    let server = FilesServer::new(DOMAIN);
    server.set_objects(|_| true);
    let root = server.create_drive("owner", "main");

    let sec_v1 = b"---\ntags: [private]\n---\nshut mkdir diary v1\n";
    let sec_v2 = b"---\ntags: [private]\n---\nshut mkdir diary v2\n";
    let sec_v1_cid = format!("sha256:{:x}", Sha256::digest(sec_v1));
    let sec_v2_cid = format!("sha256:{:x}", Sha256::digest(sec_v2));
    let sec_id = server.create_file(
        "owner",
        &root,
        "secret-diary.md",
        &sec_v1_cid,
        sec_v1.len() as u64,
    );

    let replica = FilesReplica::new(Arc::clone(&server), "a", "a.c", Role::Editor);
    for unit in keeper_files::units(DOMAIN, "a", "a.c") {
        replica.subscribe(unit).expect("subscribe");
    }
    replica.pull();

    let layout = Layout::under(state.path());
    let source = replica.source(DOMAIN);
    {
        let files = Files::new(SERVER_URL, source.clone(), None, &layout)
            .expect("files")
            .without_passes();
        files.subscribe_drives().expect("drives");
        replica.pull();
        files.stage_bytes(sec_v1).expect("stage v1");
        files.stage_bytes(sec_v2).expect("stage v2");
        files.set_folder("main", folder.path()).expect("set_folder");
    }

    // Advance `secret-diary.md` on the server to revision 2 so a queued Replace expecting
    // revision 1 produces a real `Outcome::Conflict` receipt and hits `put.rs:2103`
    // `FilesError::Storage("no free conflict name for secret-diary\0.md")`.
    server.replace_file("owner", &sec_id, &sec_v2_cid, sec_v2.len() as u64);
    replica.pull();

    let flush_req_id = "01J00000000000000000000CF3";
    let round_secret = "secret-round-01J00000000000000000BROK03";
    let queue_json = json!([
        {
            "request_id": flush_req_id,
            "drive": "main",
            "op": {
                "op": "replace",
                "entry_id": sec_id,
                "expected_revision": "1",
                "parent_id": root,
                "name": "secret-diary\u{0000}.md"
            },
            "content_id": sec_v1_cid,
            "size": sec_v1.len(),
            "mtime_ms": 1000,
            "body": null,
            "written": true,
            "domain": DOMAIN,
            "membership": 0
        }
    ]);
    fs::write(&layout.queue_file, queue_json.to_string()).expect("write queue");

    // Install a SQLite trigger on `drives` updates so `on_round_after_flush()` fails with a
    // `FilesError::Storage` message embedding `round_secret` while `files.mkdir` still succeeds.
    {
        let conn = rusqlite::Connection::open(&layout.local_db).expect("open files.sqlite");
        conn.execute_batch(&format!(
            "CREATE TRIGGER test_fail_round BEFORE UPDATE ON drives \
             BEGIN SELECT RAISE(ABORT, '{round_secret}'); END;"
        ))
        .expect("install round_error trigger");
    }

    let make_binding = || {
        let s = source.clone();
        let l = layout.clone();
        keeper_files::module::FilesBinding {
            server: SERVER_URL.to_owned(),
            domain: DOMAIN.to_owned(),
            open: Arc::new(move || {
                Files::new(SERVER_URL, s.clone(), None, &l)
                    .map(Files::without_passes)
                    .map_err(|e| e.to_string())
            }),
        }
    };

    // 1. Standalone CLI path (`compose::build_files_cli` + `Shut::call` on public `files.mkdir`).
    let door = crate::shut::door(state.path(), vec![make_binding()]);
    let (_, cli_dispatcher) = crate::compose::build_files_cli(
        crate::graph::serve_config(state.path()),
        Some(SERVER_URL),
        Vec::new(),
        Vec::new(),
        vec![make_binding()],
        &door,
    )
    .expect("build_files_cli");
    let shut = Arc::new(crate::shut::Shut {
        door: door.clone(),
        server: SERVER_URL.to_owned(),
        sources: vec![source.clone()],
    });
    let reply = Arc::clone(&shut)
        .call(
            &cli_dispatcher,
            "files.mkdir",
            json!({
                "target": {"server": SERVER_URL, "domain": DOMAIN},
                "drive": "main",
                "path": "public-folder-cli",
            }),
        )
        .await
        .expect("Shut::call files.mkdir");
    assert_eq!(reply["outcome"], json!("created"), "{reply}");
    assert_eq!(
        reply["flush_error"]["code"],
        json!("storage"),
        "expected sanitized flush_error: {reply}"
    );
    assert_eq!(
        reply["round_error"]["code"],
        json!("storage"),
        "expected sanitized round_error: {reply}"
    );
    let reply_text = reply.to_string();
    for forbidden in ["secret-diary", sec_id.as_str(), flush_req_id, round_secret] {
        assert!(
            !reply_text.contains(forbidden),
            "Shut::call (build_files_cli) files.mkdir leaked {forbidden}: {reply}"
        );
    }

    // 2. Plain dispatcher (`compose::build_searching`, without `build_files_cli`) through
    // `Shut::call` AND direct wire `relayed` call must both sanitize `flush_error`/`round_error`.
    let (_, plain_dispatcher) = crate::compose::build_searching(
        crate::graph::serve_config(state.path()),
        Some(SERVER_URL),
        Vec::new(),
        Vec::new(),
        vec![make_binding()],
        None,
        Some(&door),
    )
    .expect("build_searching");
    let reply_plain = Arc::clone(&shut)
        .call(
            &plain_dispatcher,
            "files.mkdir",
            json!({
                "target": {"server": SERVER_URL, "domain": DOMAIN},
                "drive": "main",
                "path": "public-folder-plain",
            }),
        )
        .await
        .expect("Shut::call plain files.mkdir");
    assert_eq!(reply_plain["outcome"], json!("created"), "{reply_plain}");
    assert_eq!(
        reply_plain["flush_error"]["code"],
        json!("storage"),
        "{reply_plain}"
    );
    assert_eq!(
        reply_plain["round_error"]["code"],
        json!("storage"),
        "{reply_plain}"
    );
    let plain_text = reply_plain.to_string();
    for forbidden in ["secret-diary", sec_id.as_str(), flush_req_id, round_secret] {
        assert!(
            !plain_text.contains(forbidden),
            "Shut::call (build_searching) files.mkdir leaked {forbidden}: {reply_plain}"
        );
    }

    let reply_wire = plain_dispatcher
        .relayed(
            Relayed::Wire(WireDoor::Cli),
            "files.mkdir",
            json!({
                "target": {"server": SERVER_URL, "domain": DOMAIN},
                "drive": "main",
                "path": "public-folder-wire",
            }),
        )
        .await
        .expect("wire files.mkdir");
    assert_eq!(reply_wire["outcome"], json!("created"), "{reply_wire}");
    assert_eq!(
        reply_wire["flush_error"]["code"],
        json!("storage"),
        "{reply_wire}"
    );
    assert_eq!(
        reply_wire["round_error"]["code"],
        json!("storage"),
        "{reply_wire}"
    );
    let wire_text = reply_wire.to_string();
    for forbidden in ["secret-diary", sec_id.as_str(), flush_req_id, round_secret] {
        assert!(
            !wire_text.contains(forbidden),
            "wire files.mkdir leaked {forbidden}: {reply_wire}"
        );
    }
}
