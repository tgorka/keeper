//! What a drive follows outside keeper, seen and changed (E11-REQ-24 to 26):
//! between two devices and the server in memory for what is written, and over
//! rows of jobs for what is said of the runs.

use std::path::Path;

use keeper_jobs_api::model::{Job, JobClaim};
use keeper_ports::{Rejection, Source, Unit};
use keeper_settings::connections::{
    change, is_saving, read, refused_before, refused_since, Ask, ConnectionChange as Change,
    ConnectionDocumentVm, ConnectionEnd, ConnectionOpenState as Open, ConnectionRefusedVm,
    ConnectionRunsVm, ConnectionVm, DriveConnectionsVm, Known, Run,
};
use keeper_settings::publish::{send_waiting, Target};
use keeper_settings_api::connections::{key_of, Direction, Every, Provider};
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
