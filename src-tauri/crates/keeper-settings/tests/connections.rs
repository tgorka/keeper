//! What a drive follows outside keeper, seen and changed (E11-REQ-24 to 26):
//! between two devices and the server in memory for what is written, and over
//! rows of jobs for what is said of the runs.

use std::path::Path;

use keeper_jobs_api::model::{Job, JobClaim};
use keeper_ports::{Rejection, Source, Unit};
use keeper_settings::connections::{
    asked_params, change, is_saving, origin, read, refused_before, refused_since, Ask,
    ConnectionChange as Change, ConnectionDocumentVm, ConnectionEnd, ConnectionFindVm,
    ConnectionOpenState as Open, ConnectionOriginVm, ConnectionRefusedVm, ConnectionRunsVm,
    ConnectionSettleVm, ConnectionVm, DriveConnectionsVm, Known, Run,
};
use keeper_settings::publish::{send_waiting, Target};
use keeper_settings_api::connections::{key_of, Choice, Direction, Every, Keep, Provider};
use keeper_settings_api::write::DomainKind;
use keeper_testkit::hub::Hub;
use serde_json::{json, Map, Value};

const NOW: u64 = 1_790_000_000_000;
const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;

fn target<'a>(source: &'a Source, kind: DomainKind, waiting: &'a Path) -> Target<'a> {
    Target {
        source,
        kind,
        delegated: &[],
        domains: &["own", "crew", "makidrive"],
        removed: false,
        waiting,
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(object) => object,
        _ => unreachable!("an object literal"),
    }
}

/// A document as the form writes one.
fn github() -> ConnectionDocumentVm {
    ConnectionDocumentVm {
        provider: Provider::Github,
        account: "ada".to_owned(),
        secret: None,
        include: vec!["ada/*".to_owned(), "byte-works/site@release".to_owned()],
        branch: Some("default".to_owned()),
        direction: Direction::In,
        every: Every::Day,
        runner: "runner-1".to_owned(),
        target: "files/code".to_owned(),
        keep_days: Some(7),
        trusted: false,
    }
}

fn google() -> ConnectionDocumentVm {
    ConnectionDocumentVm {
        provider: Provider::Google,
        account: "Ada \"at\" work".to_owned(),
        secret: Some("op://connections/ada".to_owned()),
        include: vec!["contacts".to_owned(), "folder:1AbC".to_owned()],
        branch: None,
        direction: Direction::Both,
        every: Every::Quarter,
        target: "files/ada".to_owned(),
        keep_days: None,
        trusted: true,
        ..github()
    }
}

fn add(name: &str, document: ConnectionDocumentVm) -> Change {
    Change::Add {
        name: name.to_owned(),
        document,
    }
}

fn replace(name: &str, was: ConnectionDocumentVm, document: ConnectionDocumentVm) -> Change {
    Change::Replace {
        name: name.to_owned(),
        was,
        document,
    }
}

fn remove(name: &str) -> Change {
    Change::Remove {
        name: name.to_owned(),
    }
}

/// The connections' documents the server holds, by key.
fn stored(hub: &Hub) -> Vec<(String, String)> {
    hub.rows("config_values")
        .iter()
        .map(|row| {
            let text: String =
                serde_json::from_str(row["value"].as_str().expect("text")).expect("a text as JSON");
            (row["key"].as_str().expect("a key").to_owned(), text)
        })
        .collect()
}

fn put(hub: &Hub, name: &str, text: &str, written_ms: u64) {
    hub.put(
        "config_values",
        object(json!({
            "key": key_of(name), "dir": "own", "value": json!(text).to_string(),
            "value_blob": null, "revision": 1, "issuer": "ana", "updated_at_ms": written_ms,
            "author_actor": "ana", "author_client": "other",
        })),
    );
}

fn seen(target: &Target<'_>, known: Known<'_>, now: u64) -> DriveConnectionsVm {
    let (vm, _) = read(target, "Mine", known, now).expect("reads");
    vm
}

fn made(target: &Target<'_>, one: &Change) -> Option<ConnectionRefusedVm> {
    change(target, one, 1).expect("written")
}

fn only(vm: DriveConnectionsVm) -> ConnectionVm {
    let [one] = <[ConnectionVm; 1]>::try_from(vm.connections).expect("one connection");
    one
}

fn owner(kind: DomainKind, act: impl FnOnce(&Hub, &Source, &Target<'_>)) {
    let hub = Hub::new();
    let (source, _) = hub.source("own", "ana", "ana.1");
    let dir = tempfile::tempdir().expect("a directory");
    act(&hub, &source, &target(&source, kind, dir.path()));
}

// ── What is written ───────────────────────────────────────────────────────

/// E11-REQ-24: an owner adds a connection, changes how often it runs and takes
/// it away: three writes of one document.
#[test]
fn an_owner_adds_changes_and_removes_one_document() {
    owner(DomainKind::Personal, |hub, _, target| {
        assert_eq!(made(target, &add("code", github())), None);
        assert_eq!(
            stored(hub),
            [(
                "connections/code.toml".to_owned(),
                "version = 1\nprovider = \"github\"\naccount = \"ada\"\n\
                 include = [\"ada/*\", \"byte-works/site@release\"]\nbranch = \"default\"\n\
                 direction = \"in\"\nevery = \"1d\"\nrunner = \"runner-1\"\n\
                 target = \"files/code\"\nkeep_days = 7\ntrusted = false\n"
                    .to_owned()
            )]
        );
        let vm = seen(target, Known::default(), NOW);
        assert_eq!((&vm.fixed, &vm.said), (&None, &None));
        let one = only(vm);
        assert_eq!((one.document, one.said), (Some(github()), None));

        let hourly = ConnectionDocumentVm {
            every: Every::Hour,
            ..github()
        };
        let slower = replace("code", github(), hourly.clone());
        assert_eq!(made(target, &slower), None);
        assert!(stored(hub)[0].1.contains("every = \"1h\""));
        let one = only(seen(target, Known::default(), NOW));
        assert_eq!(one.document, Some(hourly));

        assert_eq!(made(target, &remove("code")), None);
        assert_eq!(stored(hub), []);
        assert_eq!(seen(target, Known::default(), NOW).connections, []);
        // It is gone: taking it away again is done already.
        assert_eq!(made(target, &remove("code")), None);
    });
}

/// Every kind the contract names goes through the form and back unchanged.
#[test]
fn every_kind_of_source_is_written_and_read_back() {
    let omi = ConnectionDocumentVm {
        provider: Provider::Omi,
        include: vec!["*".to_owned()],
        secret: Some("op://connections/omi".to_owned()),
        branch: None,
        keep_days: Some(0),
        every: Every::Manual,
        target: "recordings".to_owned(),
        ..github()
    };
    owner(DomainKind::Group, |_, _, target| {
        let all = [("code", github()), ("docs", google()), ("omi", omi)];
        for (name, document) in &all {
            assert_eq!(made(target, &add(name, document.clone())), None, "{name}");
        }
        let listed = seen(target, Known::default(), NOW).connections;
        let listed: Vec<_> = listed
            .into_iter()
            .map(|one| (one.name, one.document))
            .collect();
        let sent = all.map(|(name, document)| (name.to_owned(), Some(document)));
        assert_eq!(listed, sent);
    });
}

/// What the contract refuses is said at its key and never written.
#[test]
fn what_is_refused_names_its_key_and_is_not_written() {
    owner(DomainKind::Personal, |hub, _, target| {
        assert_eq!(made(target, &add("code", github())), None);
        let with = |document: ConnectionDocumentVm| add("more", document);
        let token = format!("ghp_{}", "a".repeat(36));
        let elsewhere = || ConnectionDocumentVm {
            target: "files/more".to_owned(),
            ..github()
        };
        for (one, key) in [
            (add("code", elsewhere()), Some("name")),
            (add("Code", elsewhere()), Some("name")),
            (with(github()), Some("target")),
            (
                with(ConnectionDocumentVm {
                    account: token.clone(),
                    ..elsewhere()
                }),
                Some("account"),
            ),
            (
                with(ConnectionDocumentVm {
                    secret: Some("hunter2".to_owned()),
                    provider: Provider::Google,
                    include: vec!["contacts".to_owned()],
                    branch: None,
                    ..elsewhere()
                }),
                Some("secret"),
            ),
            (
                with(ConnectionDocumentVm {
                    direction: Direction::Both,
                    ..elsewhere()
                }),
                Some("direction"),
            ),
            // The server refuses a document that names a drive.
            (
                with(ConnectionDocumentVm {
                    include: vec!["ada/crew".to_owned()],
                    ..elsewhere()
                }),
                None,
            ),
        ] {
            let refused = made(target, &one).expect("refused");
            assert_eq!(refused.key.as_deref(), key, "{one:?}");
            assert!(!refused.sentence.contains(&token), "{refused:?}");
            assert!(refused.sentence.ends_with('.'), "{refused:?}");
        }
        assert_eq!(stored(hub).len(), 1);
    });
}

/// A form that was open while the document changed writes over nothing, and one
/// of a connection that went meanwhile does not bring it back.
#[test]
fn a_form_writes_only_over_what_it_began_with() {
    owner(DomainKind::Personal, |hub, source, target| {
        assert_eq!(made(target, &add("code", github())), None);
        let other = stored(hub)[0].1.replace("1d", "15m");
        put(hub, "code", &other, 5);
        source.replica.sync_now();
        let mine = replace("code", github(), google());
        let refused = made(target, &mine).expect("refused");
        assert!(refused.sentence.contains("changed elsewhere"));
        assert_eq!(stored(hub)[0].1, other);

        assert_eq!(made(target, &remove("code")), None);
        let refused = made(target, &mine).expect("refused");
        assert!(refused.sentence.contains("taken away"));
        assert_eq!(stored(hub), []);
    });
}

/// E11-REQ-24: no device is told who owns a drive. The server refuses an editor's
/// change, and from then on they see the list read-only with the reason; one that
/// is taken opens it again.
#[test]
fn an_editor_sees_the_list_read_only_once_the_server_said_so() {
    owner(DomainKind::Group, |hub, source, target| {
        put(hub, "code", &document(""), 5);
        let not_owner = Rejection::new("config.writer_refused", "config.writer_refused");
        hub.refuse_writes("config_values", "runner-9", not_owner);
        source.replica.sync_now();
        let before = stored(hub);
        assert_eq!(seen(target, Known::default(), NOW).fixed, None);

        let theirs = ConnectionDocumentVm {
            runner: "runner-9".to_owned(),
            target: "files/more".to_owned(),
            ..github()
        };
        let nothing = refused_before(target).expect("reads");
        assert_eq!(made(target, &add("more", theirs)), None);
        assert!(!is_saving(target, "more"));
        let said = refused_since(target, "more", &nothing).expect("reads");
        assert!(said.is_some_and(|said| said.contains("Only an owner")));
        assert_eq!(stored(hub), before);
        let vm = seen(target, Known::default(), NOW);
        assert!(vm
            .fixed
            .clone()
            .is_some_and(|why| why.contains("Only an owner")));
        assert!(vm.again);
        assert_eq!(vm.said, None, "said once");
        assert_eq!(only(vm).name, "code");

        // They were made an owner meanwhile, and try again.
        let taken = ConnectionDocumentVm {
            target: "files/more".to_owned(),
            ..github()
        };
        assert_eq!(made(target, &add("more", taken)), None);
        let vm = seen(target, Known::default(), NOW);
        assert_eq!((vm.fixed, vm.again), (None, false));
        assert_eq!(vm.connections.len(), 2);
    });
}

#[test]
fn nobody_changes_the_general_drive_or_a_removed_device() {
    owner(DomainKind::General, |hub, _, target| {
        let vm = seen(target, Known::default(), NOW);
        assert!(vm.fixed.is_some_and(|why| why.contains("operator")));
        assert!(!vm.again);
        assert!(made(target, &add("code", github())).is_some());
        let removed = Target {
            kind: DomainKind::Personal,
            removed: true,
            ..*target
        };
        assert!(made(&removed, &add("code", github())).is_some());
        assert_eq!(stored(hub), []);
    });
}

/// Without a link a change waits, is shown as it will be, and goes out with the
/// link; so does a removal.
#[test]
fn a_change_waits_for_the_link() {
    let hub = Hub::new();
    let (source, replica) = hub.source("own", "ana", "ana.1");
    let dir = tempfile::tempdir().expect("a directory");
    let target = target(&source, DomainKind::Personal, dir.path());
    let waits = |said: &str| {
        let one = only(seen(&target, Known::default(), NOW));
        assert_eq!(one.document, Some(github()));
        assert!(one.said.is_some_and(|now| now.contains(said)), "{said}");
    };

    replica.set_online(false);
    assert_eq!(made(&target, &add("code", github())), None);
    waits("It is saved when this device is online");
    assert_eq!(stored(&hub), []);
    replica.set_online(true);
    send_waiting(&source, dir.path(), 2).expect("sent");
    assert_eq!(stored(&hub).len(), 1);
    assert_eq!(only(seen(&target, Known::default(), NOW)).said, None);

    replica.set_online(false);
    assert_eq!(made(&target, &remove("code")), None);
    waits("It is taken away when this device is online");
    assert_eq!(stored(&hub).len(), 1);
    replica.set_online(true);
    send_waiting(&source, dir.path(), 3).expect("sent");
    assert_eq!(stored(&hub), []);
    assert_eq!(seen(&target, Known::default(), NOW).connections, []);
}

/// Two devices change one document: the later one is told, and the first stays.
#[test]
fn a_change_made_elsewhere_first_stands() {
    let hub = Hub::new();
    let (one, _) = hub.source("own", "ana", "ana.1");
    let (two, held) = hub.source("own", "ana", "ana.2");
    let dirs = [(); 2].map(|()| tempfile::tempdir().expect("a directory"));
    let first = target(&one, DomainKind::Personal, dirs[0].path());
    let second = target(&two, DomainKind::Personal, dirs[1].path());
    assert_eq!(made(&first, &add("code", github())), None);
    two.replica.sync_now();
    held.set_held(true);
    assert_eq!(made(&second, &remove("code")), None);
    assert!(is_saving(&second, "code"));
    let hourly = ConnectionDocumentVm {
        every: Every::Hour,
        ..github()
    };
    assert_eq!(
        made(&first, &replace("code", github(), hourly.clone())),
        None
    );
    held.set_held(false);
    two.replica.sync_now();
    let left = only(seen(&second, Known::default(), NOW));
    assert_eq!(left.document, Some(hourly));
    assert!(left
        .said
        .is_some_and(|said| said.contains("elsewhere first")));
}

/// A document this keeper cannot read is shown as it stands, never written over,
/// and may be taken away. One with a secret in it is not shown.
#[test]
fn a_kind_this_keeper_does_not_know_is_shown_and_never_rewritten() {
    owner(DomainKind::Personal, |hub, source, target| {
        let notion = document("").replace("github", "notion");
        let newer = document("order = \"newest\"\n");
        let secret = document("").replace("\"ada\"", &format!("\"ghp_{}\"", "a".repeat(36)));
        // Of no known shape, under a key that says what it is.
        let plain = document("").replace("github", "google") + "secret = \"correct horse\"\n";
        put(hub, "newer", &newer, 5);
        put(hub, "plain", &plain, 5);
        put(hub, "notion", &notion, 5);
        put(hub, "secret", &secret, 5);
        source.replica.sync_now();
        let before = stored(hub);
        let listed = seen(target, Known::default(), NOW).connections;
        let unread: Vec<_> = listed
            .iter()
            .map(|one| {
                assert_eq!(one.document, None);
                let unread = one.unread.as_ref().expect("cannot be read");
                (unread.sentence.as_str(), unread.text.as_deref())
            })
            .collect();
        assert_eq!(
            unread,
            [
                ("order: a connection has no such key.", Some(newer.as_str())),
                (
                    "This keeper does not know this kind of source.",
                    Some(notion.as_str())
                ),
                (
                    "secret: it must be a reference, op://<vault>/<item>, never the secret.",
                    None
                ),
                (
                    "account: it looks like a credential; name where the secret is kept instead.",
                    None
                ),
            ]
        );
        let refused = made(target, &replace("notion", github(), google())).expect("refused");
        assert!(refused.sentence.contains("does not write over it"));
        assert!(made(target, &add("notion", google())).is_some());
        assert_eq!(stored(hub), before);
        assert_eq!(made(target, &remove("notion")), None);
        assert_eq!(stored(hub).len(), 3);
    });
}

// ── What is said of the runs ──────────────────────────────────────────────

fn document(more: &str) -> String {
    format!(
        "version = 1\nprovider = \"github\"\naccount = \"ada\"\ninclude = [\"ada/*\"]\n\
         runner = \"runner-1\"\ntarget = \"files/code\"\n{more}"
    )
}

/// The job of a run of `code`, `n` told apart by its id.
fn job(n: u32, state: &str, submitted_ms: u64, more: Value) -> Job {
    let mut row = object(json!({
        "id": format!("01JF{n:022}"), "domain": "own", "page_key": "own/open",
        "kind": "connection.sync",
        "input": {"refs": [], "params":
            {"connection": "code", "runner": "runner-1", "reason": "schedule"}},
        "input_blob": null, "input_digest": "sha256:00", "runs_on": "node:connection",
        "state": state, "attempt": 0, "max_attempts": 3, "not_before_ms": 0, "plan_blob": null,
        "plan_attempt_id": null, "note": null, "result": null, "result_blob": null,
        "effects": null, "error_code": null, "error_sentence": null, "submitter_actor": "tool",
        "submitter_client": "tool.1", "submitter_context": null,
        "submitted_at_ms": submitted_ms, "updated_at_ms": submitted_ms, "ended_at_ms": null,
        "cancel_requested_at_ms": null, "revision": 1, "author_actor": "tool",
        "author_client": "tool.1",
    }));
    row.extend(object(more));
    serde_json::from_value(Value::Object(row)).expect("a job")
}

fn run(job: Job) -> Run {
    Run::of(job, None).expect("a run")
}

/// A run its runner renewed at `renewed_ms`.
fn held(job: Job, renewed_ms: u64) -> Run {
    let claim: JobClaim = serde_json::from_value(json!({
        "job_id": job.id, "domain": "own", "page_key": "own/open", "holder_actor": "tool",
        "holder_client": "tool.1", "attempt_id": format!("01K{:023}", 1), "epoch": 1,
        "lease_ms": 360_000, "acquired_at_ms": renewed_ms, "renewed_at_ms": renewed_ms,
        "released": false, "revision": 1, "author_actor": "tool", "author_client": "tool.1",
    }))
    .expect("a claim");
    Run::of(job, Some(claim)).expect("a run")
}

/// What is said of `code`'s runs, on a device that hears the drive.
fn said_of(text: &str, written_ms: u64, runs: &[Run], now: u64) -> (ConnectionRunsVm, Option<u64>) {
    let hub = Hub::new();
    put(&hub, "code", text, written_ms);
    let (source, _) = hub.source("own", "ana", "ana.1");
    source.replica.sync_now();
    let dir = tempfile::tempdir().expect("a directory");
    let target = target(&source, DomainKind::Personal, dir.path());
    let known = Known {
        runs: Some(runs),
        since_ms: Some(0),
        asks: &[],
    };
    let (vm, turn) = read(&target, "Mine", known, now).expect("reads");
    (only(vm).runs.expect("they are here"), turn)
}

/// E11-REQ-26: when a run is due and since when it is late is the contract's
/// answer in every one of its cases.
#[test]
fn due_and_late_are_the_vectors_answers() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../syncular");
    let text = std::fs::read_to_string(path.join("connections.vectors.json")).expect("vectors");
    let vectors: Value = serde_json::from_str(&text).expect("JSON");
    let cases = vectors["schedule"].as_array().expect("cases");
    assert!(cases.len() > 10);
    for case in cases {
        let now = case["now_ms"].as_u64().expect("a time");
        let mut runs = Vec::new();
        if let Some(ended) = case["runs"]["last_ended_ms"].as_u64() {
            let ended = json!({"ended_at_ms": ended, "result": {"outcome": "ok"}});
            runs.push(run(job(1, "succeeded", 1, ended)));
        }
        match case["runs"]["open"]["state"].as_str() {
            Some("waiting") => {
                let since = case["runs"]["open"]["since_ms"].as_u64().expect("a time");
                runs.push(run(job(2, "queued", since, json!({}))));
            }
            Some("running") => runs.push(held(job(2, "claimed", now, json!({})), now)),
            _ => {}
        }
        let every = case["every"].as_str().expect("a word");
        let text = document(&format!("every = \"{every}\"\n"));
        let written = case["written_ms"].as_u64().unwrap_or(0);
        let (said, _) = said_of(&text, written, &runs, now);
        // 0 is a time nobody can tell, which the window is not given.
        let due = case["due_ms"].as_u64().filter(|due| *due > 0);
        let name = &case["name"];
        assert_eq!(said.due_ms, due, "{name}");
        assert_eq!(said.due, due.is_some_and(|due| due <= now), "{name}");
        assert_eq!(said.late_since_ms, case["late_since_ms"].as_u64(), "{name}");
    }
}

/// E11-REQ-26: `every = 1d`, and the last run ended 50 hours ago.
#[test]
fn a_run_fifty_hours_old_is_late_for_two() {
    let ended = json!({
        "ended_at_ms": NOW - 50 * HOUR, "result": {"connection": "code", "outcome": "ok",
        "counts": {"added": 3, "changed": 1, "removed": 0, "unchanged": 900, "sent": 0}},
    });
    let runs = [run(job(1, "succeeded", NOW - 51 * HOUR, ended))];
    let (said, turn) = said_of(&document(""), NOW - 90 * DAY, &runs, NOW);
    assert_eq!(said.late_since_ms, Some(NOW - 2 * HOUR));
    assert_eq!((said.due, said.due_ms), (true, Some(NOW - 26 * HOUR)));
    let last = said.last.expect("a run");
    assert_eq!((last.end, last.why), (ConnectionEnd::Done, None));
    let counts = last.counts.expect("counts");
    assert_eq!(
        (counts.added, counts.changed, counts.unchanged),
        (3, 1, 900)
    );
    assert_eq!((said.no_run, said.ask_off, turn), (None, None, None));
}

/// The view is read again when a run becomes due, and when it becomes late.
#[test]
fn it_says_when_the_clock_alone_changes_it() {
    let ended = |ago: u64| {
        let ended = json!({"ended_at_ms": NOW - ago, "result": {"outcome": "partial"}});
        [run(job(1, "succeeded", NOW - ago, ended))]
    };
    let (said, turn) = said_of(&document(""), 1, &ended(HOUR), NOW);
    assert_eq!((said.due, turn), (false, Some(NOW + 23 * HOUR)));
    assert_eq!(said.last.expect("a run").end, ConnectionEnd::Partial);
    let (said, turn) = said_of(&document(""), 1, &ended(30 * HOUR), NOW);
    assert_eq!((said.due, said.late_since_ms), (true, None));
    assert_eq!(turn, Some(NOW + 18 * HOUR + 1));
}

/// E11-REQ-27: a run somebody asked for is on its way, waits, is run and ends.
#[test]
fn a_run_asked_for_is_told_in_each_of_its_states() {
    let asked = json!({"input": {"params":
        {"connection": "code", "runner": "runner-1", "reason": "asked"}}});
    let hourly = document("every = \"1h\"\n");
    let open = |runs: &[Run]| {
        let (said, _) = said_of(&hourly, 1, runs, NOW);
        let open = said.open.expect("a run");
        assert!(open.asked);
        assert_eq!(open.runner, "runner-1");
        assert!(said.ask_off.is_some(), "one is enough");
        (open.state, open.since_ms)
    };
    let queued = run(job(1, "queued", NOW - 9, asked.clone()));
    assert_eq!(open(&[queued]), (Open::Waiting, NOW - 9));
    let running = held(job(1, "claimed", NOW - 9, asked.clone()), NOW - 5);
    assert_eq!(open(&[running]), (Open::Running, NOW - 5));
    // Its runner went away in the middle: it waits again.
    let cut = held(job(1, "claimed", NOW - 9 * HOUR, asked), NOW - HOUR);
    assert_eq!(open(&[cut]), (Open::Waiting, NOW - 9 * HOUR));
}

/// What was asked for here and has no row yet is on its way, and what the server
/// did not take is said until another run came.
#[test]
fn an_ask_is_said_before_its_job_is_here() {
    let hub = Hub::new();
    put(&hub, "code", &document(""), NOW);
    let (source, _) = hub.source("own", "ana", "ana.1");
    source.replica.sync_now();
    let dir = tempfile::tempdir().expect("a directory");
    let target = target(&source, DomainKind::Personal, dir.path());
    let ask = |refused: Option<&str>| {
        let asks = [Ask {
            connection: "code".to_owned(),
            runner: "runner-1".to_owned(),
            at_ms: NOW,
            choices: Vec::new(),
            refused: refused.map(|code| (Some(code.to_owned()), code.to_owned())),
        }];
        // The same while the drive's other runs are not here: one is enough.
        let [here, not_here] = [Some(&[] as &[Run]), None].map(|runs| {
            let known = Known {
                runs,
                since_ms: None,
                asks: &asks,
            };
            let said = only(seen(&target, known, NOW))
                .runs
                .expect("an ask is known");
            assert_eq!(said.ask_off.is_some(), refused.is_none());
            said
        });
        assert_eq!(here.open, not_here.open);
        assert_eq!(here.ask_refused, not_here.ask_refused);
        assert_eq!((not_here.no_run, not_here.due_ms), (None, None));
        here
    };
    let sent = ask(None);
    assert_eq!(sent.open.map(|open| open.state), Some(Open::Sending));
    assert_eq!((sent.due_ms, sent.late_since_ms), (None, None));
    let reader = ask(Some("hq.job.forbidden"));
    assert_eq!(reader.open, None);
    assert!(reader
        .ask_refused
        .is_some_and(|why| why.contains("an editor")));
    let off = ask(Some("hq.job.node_placement_off"));
    assert!(off.ask_refused.is_some_and(|why| why.contains("operator")));
}

/// E11-REQ-25: two conflicts and one skipped item, each conflict with where its
/// file lies. A run that failed after them does not take them away, and says why.
#[test]
fn what_the_last_run_found_stands_until_another_one_looked() {
    let hub = Hub::new();
    put(&hub, "code", &document(""), NOW);
    let entry = |n: u32, parent: u32, name: &str, kind: &str| {
        hub.put(
            "files_entries",
            object(json!({
                "id": format!("01JF{n:022}"), "domain": "own", "drive_key": "own/main",
                "parent_id": format!("01JF{parent:022}"), "name": name,
                "name_fold": name.to_lowercase(), "kind": kind, "lifecycle": "live",
            })),
        );
    };
    entry(1, 1, "main", "dir");
    entry(2, 2, ".keeper-logs", "dir");
    entry(3, 1, "files", "dir");
    entry(4, 3, "code", "dir");
    entry(5, 4, "app", "dir");
    entry(6, 5, "main.rs", "file");
    let mapped = format!("01JF{:022}", 6);
    hub.put(
        "kg_file_refs",
        object(json!({"id": "r", "entry_id": mapped, "graph": "own", "node_id": "n1"})),
    );
    hub.put(
        "kg_nodes",
        object(json!({"id": "n1", "lifecycle": "active"})),
    );
    let (source, _) = hub.source("own", "ana", "ana.1");
    source
        .replica
        .subscribe(Unit::of("files_drive", "own/main"))
        .expect("asked");
    source.replica.sync_now();
    let dir = tempfile::tempdir().expect("a directory");
    let target = target(&source, DomainKind::Personal, dir.path());

    let told = json!({"ended_at_ms": NOW - 3 * HOUR, "result": {
        "connection": "code", "outcome": "partial",
        "conflicts": [
            {"path": "app/main.rs", "entry_id": mapped, "kind": "changed_here"},
            {"path": "app/gone.rs", "entry_id": null, "kind": "removed_here"},
        ],
        "skipped": [{"path": "app/link", "reason": "it is a link"}],
        "offered": [{"path": "old", "entry_id": format!("01JF{:022}", 5)}],
        "more": 4,
    }});
    let failed = json!({
        "ended_at_ms": NOW - HOUR, "error_code": "connection.sync.drive_refused",
        "error_sentence": "forbidden",
    });
    let runs = [
        run(job(1, "succeeded", NOW - 4 * HOUR, told)),
        run(job(2, "failed", NOW - 2 * HOUR, failed)),
    ];
    let known = Known {
        runs: Some(&runs),
        since_ms: Some(1),
        asks: &[],
    };
    let one = only(seen(&target, known, NOW));
    assert!(!one.target_missing);
    let said = one.runs.expect("they are here");
    let last = said.last.expect("a run");
    assert_eq!(last.end, ConnectionEnd::Failed);
    assert_eq!(
        last.why.as_deref(),
        Some("The operator has not opened this folder to the runner yet.")
    );
    assert_eq!(last.told.as_deref(), Some("forbidden"));
    let found = said.found.expect("the run before it told");
    assert_eq!((found.ended_ms, found.more), (NOW - 3 * HOUR, 4));
    let [here, gone] = found.conflicts.as_slice() else {
        panic!("two conflicts: {found:?}");
    };
    assert_eq!(here.kind.as_deref(), Some("changed_here"));
    let file = here.file.as_ref().expect("it is here");
    assert_eq!(
        (
            file.drive.as_str(),
            file.folder.as_str(),
            file.name.as_str(),
            file.entry_id.as_str(),
            file.node.as_deref()
        ),
        (
            "main",
            "files/code/app",
            "main.rs",
            mapped.as_str(),
            Some("n1")
        )
    );
    assert_eq!((gone.path.as_str(), &gone.file), ("app/gone.rs", &None));
    assert_eq!(found.skipped[0].why.as_deref(), Some("it is a link"));
    assert_eq!(found.offered[0].path, "old");

    // Another folder: a runner never makes it.
    put(
        &hub,
        "code",
        &document("").replace("files/code", "Files/Other"),
        NOW,
    );
    source.replica.sync_now();
    assert!(only(seen(&target, known, NOW)).target_missing);
    put(
        &hub,
        "code",
        &document("").replace("files/code", "Files/CODE"),
        NOW,
    );
    source.replica.sync_now();
    assert!(!only(seen(&target, known, NOW)).target_missing);
}

/// A run that ended before the rows here begin is not among them: that there was
/// none is said only of a younger document, and since when it is late only as far
/// back as is known.
#[test]
fn what_the_rows_do_not_reach_is_not_claimed() {
    let since = NOW - 40 * DAY;
    let said = |written: u64, revision: u64| {
        let hub = Hub::new();
        put(&hub, "code", &document(""), written);
        let mut row = hub.rows("config_values").remove(0);
        row.insert("revision".to_owned(), json!(revision));
        hub.put("config_values", row);
        let (source, _) = hub.source("own", "ana", "ana.1");
        source.replica.sync_now();
        let dir = tempfile::tempdir().expect("a directory");
        let target = target(&source, DomainKind::Personal, dir.path());
        let known = Known {
            runs: Some(&[]),
            since_ms: Some(since),
            asks: &[],
        };
        let said = only(seen(&target, known, NOW)).runs.expect("they are here");
        (said.no_run.expect("no run"), said.late_since_ms)
    };
    let new = "It has not run yet.".to_owned();
    let none = "No run this month or the last.".to_owned();
    assert_eq!(said(NOW - HOUR, 1), (new.clone(), None));
    assert_eq!(said(NOW - 3 * DAY, 1), (new, Some(NOW - 2 * DAY)));
    // Changed an hour ago, and it may well have run before.
    assert_eq!(said(NOW - HOUR, 4), (none.clone(), None));
    assert_eq!(said(NOW - 300 * DAY, 1), (none, Some(since + DAY)));
}

/// A change that waits is not answered with the refusal of the one before it.
#[test]
fn an_older_refusal_is_no_answer_to_a_change_that_waits() {
    let hub = Hub::new();
    let (source, replica) = hub.source("own", "ana", "ana.1");
    let dir = tempfile::tempdir().expect("a directory");
    let target = target(&source, DomainKind::Personal, dir.path());
    let malformed = Rejection::new("config.malformed", "config.malformed");
    hub.refuse_writes("config_values", "runner-9", malformed);
    assert_eq!(made(&target, &add("code", github())), None);
    let other = ConnectionDocumentVm {
        runner: "runner-9".to_owned(),
        ..github()
    };
    let nothing = refused_before(&target).expect("reads");
    assert_eq!(made(&target, &replace("code", github(), other)), None);
    let said = refused_since(&target, "code", &nothing).expect("reads");
    assert!(said.is_some_and(|said| said.contains("did not accept")));

    replica.set_online(false);
    let before = refused_before(&target).expect("reads");
    assert_eq!(made(&target, &remove("code")), None);
    let said = refused_since(&target, "code", &before).expect("reads");
    assert_eq!(said, None);
    let one = only(seen(&target, Known::default(), NOW));
    assert!(one.said.is_some_and(|said| said.starts_with("Waiting")));
}

/// A device that does not hear the drive calls nobody late, and one without the
/// rows says nothing of the runs.
#[test]
fn a_device_out_of_reach_calls_nobody_late() {
    let hub = Hub::new();
    put(&hub, "code", &document(""), 1);
    let (source, replica) = hub.source("own", "ana", "ana.1");
    source.replica.sync_now();
    replica.set_online(false);
    let dir = tempfile::tempdir().expect("a directory");
    let target = target(&source, DomainKind::Personal, dir.path());
    let ended = json!({"ended_at_ms": NOW - 50 * HOUR, "result": {"outcome": "ok"}});
    let runs = [run(job(1, "succeeded", NOW - 51 * HOUR, ended))];
    let known = Known {
        runs: Some(&runs),
        since_ms: None,
        asks: &[],
    };
    let (vm, turn) = read(&target, "Mine", known, NOW).expect("reads");
    assert!(!vm.current);
    let said = only(vm).runs.expect("they are here");
    // When the next one was to be is known; that it did not come is not.
    assert_eq!((said.due, said.due_ms), (false, Some(NOW - 26 * HOUR)));
    assert_eq!((said.late_since_ms, turn), (None, None));

    // Its lease is long over, and what was heard is that it was running.
    let claimed = job(1, "claimed", NOW - 9 * HOUR, json!({}));
    let runs = [held(claimed, NOW - 8 * HOUR)];
    let known = Known {
        runs: Some(&runs),
        ..known
    };
    let said = only(seen(&target, known, NOW)).runs.expect("they are here");
    assert_eq!(said.open.map(|open| open.state), Some(Open::Running));
    let none = Known {
        runs: Some(&[]),
        ..known
    };
    let said = only(seen(&target, none, NOW)).runs.expect("they are here");
    let unknown = "No run is known on this device.";
    assert_eq!((said.no_run.as_deref(), said.due_ms), (Some(unknown), None));
    assert_eq!(only(seen(&target, Known::default(), NOW)).runs, None);
}

// ── What a person chooses (E12 S4, D-95) ──────────────────────────────────

/// A drive that follows papers of Google's into `files/papers`, with a plan that
/// was changed on two sides, a talk that was too, and a note changed here alone.
struct Papers {
    hub: Hub,
    source: Source,
    dir: tempfile::TempDir,
}

const PLAN_URL: &str = "https://docs.google.com/document/d/doc/edit";
const TALK_URL: &str = "https://docs.google.com/presentation/d/talk/edit";

fn entry_id(n: u32) -> String {
    format!("01JF{n:022}")
}

/// `google`'s document, whose edits go `direction`.
fn googles(direction: &str) -> String {
    format!(
        "version = 1\nprovider = \"google\"\naccount = \"ada\"\ninclude = [\"file:doc\"]\n\
         secret = \"op://connections/ada\"\nrunner = \"runner-1\"\n\
         target = \"files/papers\"\ndirection = \"{direction}\"\n"
    )
}

impl Papers {
    fn new(direction: &str) -> Self {
        let hub = Hub::new();
        put(&hub, "code", &googles(direction), NOW - DAY);
        hub.put("actors", object(json!({"id": "ana", "kind": "person"})));
        let (source, _) = hub.source("own", "ana", "ana.1");
        let unit = Unit::of("files_drive", "own/main");
        source.replica.subscribe(unit).expect("asked");
        let papers = Self {
            hub,
            source,
            dir: tempfile::tempdir().expect("a directory"),
        };
        papers.entry(1, 1, "main", "dir", "server");
        papers.entry(2, 1, "files", "dir", "ana");
        papers.entry(3, 2, "papers", "dir", "ana");
        papers.entry(4, 3, "Plan.md", "file", "ana");
        papers.entry(5, 3, "Plan.outside.md", "file", "connection-own");
        papers.entry(6, 3, "Talk.pptx", "file", "ana");
        papers.entry(7, 3, "Talk.outside.pptx", "file", "connection-own");
        papers.entry(8, 3, "Note.md", "file", "ana");
        papers
    }

    fn entry(&self, n: u32, parent: u32, name: &str, kind: &str, author: &str) {
        self.hub.put(
            "files_entries",
            object(json!({
                "id": entry_id(n), "domain": "own", "drive_key": "own/main",
                "parent_id": entry_id(parent), "name": name, "name_fold": name.to_lowercase(),
                "kind": kind, "lifecycle": "live", "revision": format!("{n}0"),
                "author_actor": author,
            })),
        );
        self.source.replica.sync_now();
    }

    fn with<T>(
        &self,
        runs: &[Run],
        asks: &[Ask],
        f: impl FnOnce(&Target<'_>, Known<'_>) -> T,
    ) -> T {
        let known = Known {
            runs: Some(runs),
            since_ms: Some(1),
            asks,
        };
        f(
            &target(&self.source, DomainKind::Personal, self.dir.path()),
            known,
        )
    }

    /// The conflicts by their names here.
    fn conflicts(&self, runs: &[Run], asks: &[Ask]) -> Vec<ConnectionFindVm> {
        let said = self.with(runs, asks, |target, known| {
            only(seen(target, known, NOW)).runs
        });
        let found = said.expect("they are here").found.expect("a run told");
        found.conflicts
    }

    fn settle(&self, runs: &[Run], asks: &[Ask], n: u32) -> ConnectionSettleVm {
        let mut conflicts = self.conflicts(runs, asks).into_iter();
        let conflict = conflicts.find(|one| one.entry_id == Some(entry_id(n)));
        conflict.and_then(|one| one.settle).expect("a conflict")
    }

    fn origin(&self, runs: &[Run], n: u32, head: Option<&str>) -> Option<ConnectionOriginVm> {
        self.with(runs, &[], |target, known| {
            origin(target, known, NOW, &entry_id(n), head).expect("reads")
        })
    }
}

/// A result as the runner writes one, with these `conflicts`.
fn told(ended_ms: u64, conflicts: &[(&str, u32, &str)], skipped: Value) -> Value {
    let conflicts: Vec<Value> = conflicts
        .iter()
        .map(|(path, n, kind)| json!({"path": path, "entry_id": entry_id(*n), "kind": kind}))
        .collect();
    let item = |name: &str, path: &str, url: &str| json!({"name": name, "revision": "2026-12-20T08:14:03.120Z", "path": path, "url": url});
    json!({"ended_at_ms": ended_ms, "result": {
        "connection": "code", "outcome": if conflicts.is_empty() { "ok" } else { "partial" },
        "counts": {"added": 0, "changed": 0, "removed": 0, "unchanged": 3, "sent": 0},
        "items": [item("Plan", "Plan.md", PLAN_URL), item("Talk", "Talk.pptx", TALK_URL)],
        "conflicts": conflicts, "skipped": skipped, "offered": [], "more": 0,
    }})
}

const BOTH: [(&str, u32, &str); 3] = [
    ("Plan.md", 4, "changed_both"),
    ("Talk.pptx", 6, "changed_both"),
    ("Note.md", 8, "changed_here"),
];

fn scheduled(n: u32, ended_ms: u64, more: Value) -> Run {
    run(job(n, "succeeded", ended_ms - 60_000, more))
}

/// The run that carries `keep` for the file `entry`, asked for at `at_ms`.
fn resolving(n: u32, state: &str, at_ms: u64, entry: u32, keep: &str, more: Value) -> Job {
    let mut job = job(n, state, at_ms, more);
    let input = json!({"refs": [], "params": {
        "connection": "code", "runner": "runner-1", "reason": "asked",
        "resolve": [{"entry_id": entry_id(entry), "keep": keep}],
    }});
    job.input = Some(serde_json::from_value(input).expect("an input"));
    job
}

/// E12-REQ-12: each conflict names the text beside it, with what both are compared
/// by, and offers both; one that was only changed here offers the outside one.
#[test]
fn a_conflict_offers_the_two_texts_a_runner_acts_on() {
    let papers = Papers::new("both");
    let runs = [scheduled(1, NOW - HOUR, told(NOW - HOUR, &BOTH, json!([])))];
    let conflicts = papers.conflicts(&runs, &[]);
    assert_eq!(conflicts.len(), 3);
    let plan = papers.settle(&runs, &[], 4);
    let outside = plan.outside.expect("it stands beside it");
    assert_eq!(
        (outside.entry_id.as_str(), outside.revision.as_str()),
        (entry_id(5).as_str(), "50")
    );
    assert_eq!(plan.revision.as_deref(), Some("40"));
    assert_eq!(plan.keeps, [Keep::Here, Keep::Outside]);
    assert_eq!((plan.chosen, plan.again), (None, None));
    assert_eq!(papers.settle(&runs, &[], 6).keeps.len(), 2);
    let note = papers.settle(&runs, &[], 8);
    assert_eq!((note.outside, note.keeps), (None, vec![Keep::Outside]));

    // A person's own file of the name is no text from outside.
    papers.entry(5, 3, "Plan.outside.md", "file", "ana");
    assert_eq!(papers.settle(&runs, &[], 4).outside, None);
    // A runner of a source that is only read keeps no second text and acts on no
    // choice, so a file of such a name is one of the source's own.
    let text = googles("both");
    let text = text.replace("google", "omi").replace("\"both\"", "\"in\"");
    put(
        &papers.hub,
        "code",
        &text.replace("file:doc", "*"),
        NOW - DAY,
    );
    papers.source.replica.sync_now();
    assert_eq!(papers.settle(&runs, &[], 8).keeps, []);
    let talk = papers.settle(&runs, &[], 6);
    assert_eq!((talk.outside, talk.keeps), (None, vec![]));

    // Google's runs act on one for files, and for contacts whose edits go back.
    for (what, direction, keeps) in [
        ("folder:1XyZ", "in", vec![Keep::Outside]),
        ("contacts", "both", vec![Keep::Outside]),
        ("contacts", "in", vec![]),
        ("calendar:primary", "in", vec![]),
    ] {
        let text = googles(direction).replace("file:doc", what);
        put(&papers.hub, "code", &text, NOW - DAY);
        papers.source.replica.sync_now();
        let note = papers.settle(&runs, &[], 8);
        assert_eq!(note.keeps, keeps, "{what} {direction}");
    }
}

/// E12-REQ-13: from the press to its end a choice says where it is and to whom it
/// went, and nothing more can be chosen for that file meanwhile.
#[test]
fn a_choice_says_where_it_is_until_its_run_ends() {
    let papers = Papers::new("both");
    let found = scheduled(1, NOW - HOUR, told(NOW - HOUR, &BOTH, json!([])));
    let ask = |refused: Option<&str>| Ask {
        connection: "code".to_owned(),
        runner: "runner-1".to_owned(),
        at_ms: NOW - 1_000,
        choices: vec![Choice {
            entry_id: entry_id(4),
            keep: Keep::Outside,
        }],
        refused: refused.map(|code| (Some(code.to_owned()), code.to_owned())),
    };
    let sending = papers.settle(std::slice::from_ref(&found), &[ask(None)], 4);
    let chosen = sending.chosen.expect("it is on its way");
    assert_eq!(
        (chosen.keep, chosen.state, chosen.runner.as_str()),
        (Keep::Outside, Open::Sending, "runner-1")
    );
    assert_eq!(sending.keeps, []);
    let other = papers.settle(std::slice::from_ref(&found), &[ask(None)], 6);
    assert_eq!((other.chosen, other.keeps.len()), (None, 2));

    let queued = resolving(2, "queued", NOW - 900, 4, "outside", json!({}));
    let runs = [found.clone(), run(queued)];
    let waits = papers.settle(&runs, &[], 4).chosen.expect("it waits");
    assert_eq!((waits.state, waits.since_ms), (Open::Waiting, NOW - 900));
    let claimed = resolving(2, "claimed", NOW - 900, 4, "outside", json!({}));
    let runs = [found.clone(), held(claimed, NOW - 500)];
    let runs_now = papers.settle(&runs, &[], 4).chosen.expect("it runs");
    assert_eq!(
        (runs_now.state, runs_now.since_ms),
        (Open::Running, NOW - 500)
    );

    // The run settled it: the next result does not name it any more.
    let left = &BOTH[1..];
    let done = resolving(
        2,
        "succeeded",
        NOW - 900,
        4,
        "outside",
        told(NOW - 10, left, json!([])),
    );
    let conflicts = papers.conflicts(&[found.clone(), run(done)], &[]);
    let names: Vec<&str> = conflicts.iter().map(|one| one.path.as_str()).collect();
    assert_eq!(names, ["Talk.pptx", "Note.md"]);

    // The server did not take it: it may be chosen again, and says why.
    let refused = papers.settle(&[found], &[ask(Some("hq.job.forbidden"))], 4);
    assert_eq!(refused.keeps.len(), 2);
    let why = "Only an editor of this drive can start a run.";
    assert_eq!(refused.again.as_deref(), Some(why));
}

/// E12-REQ-13: when the run fails the conflict is there again with its sentence,
/// and so is one a run that ended well left as it was.
#[test]
fn a_choice_that_settled_nothing_says_why() {
    let papers = Papers::new("both");
    let found = scheduled(1, NOW - HOUR, told(NOW - HOUR, &BOTH, json!([])));
    let after = |state: &str, more: Value| {
        let choosing = run(resolving(2, state, NOW - 900, 4, "here", more));
        let said = papers.settle(&[found.clone(), choosing], &[], 4);
        assert_eq!((said.chosen, said.keeps.len()), (None, 2));
        said.again.expect("a sentence")
    };
    let failed = json!({
        "ended_at_ms": NOW - 10, "error_code": "connection.sync.signed_out",
        "error_sentence": "Google wants the account to sign in again.",
    });
    assert_eq!(
        after("failed", failed),
        "The run failed. The runner could not sign in to the source. \
         Google wants the account to sign in again."
    );
    assert_eq!(
        after("cancelled", json!({"ended_at_ms": NOW - 10})),
        "The run was cancelled before it settled this."
    );
    let why = "Google does not let this account change it";
    let left = json!([{"path": "Plan.md", "reason": why}]);
    assert_eq!(
        after("succeeded", told(NOW - 10, &BOTH, left)),
        format!("The runner left it: {why}.")
    );
    assert_eq!(
        after("succeeded", told(NOW - 10, &BOTH, json!([]))),
        "The run ended and left it as it was. It asks once more where one of the texts changed \
         after the choice."
    );

    // Once another run looked, an older choice has nothing to say any more.
    let old = json!({"ended_at_ms": NOW - 2 * HOUR, "error_code": null, "error_sentence": null});
    let old = run(resolving(3, "dead", NOW - 3 * HOUR, 4, "here", old));
    assert_eq!(papers.settle(&[old, found], &[], 4).again, None);
}

/// The choice goes as the contract's `resolve`, and only where there is one.
#[test]
fn the_params_of_a_run_carry_a_choice() {
    let choice = Choice {
        entry_id: entry_id(4),
        keep: Keep::Outside,
    };
    let params = asked_params("code", "runner-1", Some(&choice));
    assert_eq!(
        Value::Object(params),
        json!({
            "connection": "code", "runner": "runner-1", "reason": "asked",
            "resolve": [{"entry_id": entry_id(4), "keep": "outside"}],
        })
    );
    assert!(!asked_params("code", "runner-1", None).contains_key("resolve"));
}

/// E12-REQ-14: a file is known as Google's by the last run or by its own head,
/// with its original's address and whether edits go back; no other file is.
#[test]
fn a_copy_of_googles_is_known_with_its_original() {
    let runs = [scheduled(1, NOW - HOUR, told(NOW - HOUR, &BOTH, json!([])))];
    for (direction, sends) in [("in", false), ("both", true)] {
        let papers = Papers::new(direction);
        let plan = papers.origin(&runs, 4, None).expect("a copy");
        assert_eq!((plan.copy, plan.provider), (true, Provider::Google));
        assert_eq!(plan.connection.as_deref(), Some("code"));
        assert_eq!(plan.url.as_deref(), Some(PLAN_URL));
        assert_eq!((plan.sends, plan.stays), (sends, None), "{direction}");
        assert_eq!(plan.conflict.expect("it is in one").path, "Plan.md");

        // A presentation never goes back, whatever the connection does.
        let talk = papers.origin(&runs, 6, None).expect("a copy");
        assert!(!talk.sends);
        assert_eq!(talk.stays.is_some(), sends, "{direction}");

        // Without a run that lists it the file's own head tells it.
        papers.entry(9, 3, "Form.md", "file", "connection-own");
        assert_eq!(papers.origin(&runs, 9, None), None);
        let head = "https://docs.google.com/forms/d/f/edit";
        let form = papers.origin(&[], 9, Some(head)).expect("a copy");
        assert_eq!((form.url.as_deref(), form.sends), (Some(head), false));
        // Its head may be anybody's words: only an address of Google's is one.
        for odd in [
            "http://docs.google.com/document/d/x/edit",
            "https://docs.google.com.example.org/document/d/x",
            "https://example.org/?docs.google.com",
            "https://example.org\\.google.com/x",
            "https://docs.google.com@example.org/x",
            "https://example.org\t.google.com/x",
            "javascript:alert(1)",
        ] {
            assert_eq!(papers.origin(&[], 9, Some(odd)), None, "{odd}");
        }
    }
    let papers = Papers::new("both");
    // What lies elsewhere in the drive is its person's own, unless it says so.
    papers.entry(10, 2, "Mine.md", "file", "ana");
    assert_eq!(papers.origin(&runs, 10, None), None);
    let left = papers.origin(&runs, 10, Some(PLAN_URL)).expect("a copy");
    assert_eq!((left.connection, left.sends), (None, false));
    assert!(left.stays.is_some());
    assert_eq!(papers.origin(&runs, 99, None), None);
}
