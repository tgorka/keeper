#![allow(clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_companion_api::{
    AboutNodeInput, CompanionReason, HistoryState, KeepInput, KeepScope, NeighboursInput,
    NextInput, OrganizeChange, OrganizeInput, SaveInput, SendInput, Shelf, StopInput, ThreadsInput,
    TranscriptInput, WindowInput, WindowSignInInput,
};
use keeper_ports::companion::{
    Change, CompanionError, CompanionServer as _, Consent, ConsentScope, DriveFacts, GrantState,
    History as _, Pending, PendingApproval, ProjectRecord, Reader, Refusal, Role, RunPhase,
    ServerFacts, Snapshot, ThreadDelta, ThreadItem, ThreadRecord, ThreadSnapshot, ToolCallRecord,
    ToolCallStatus, WindowSession, Written,
};
use keeper_testkit::companion::{
    Command, FakeCompanionServer, RecordedHome, Script, ENVIRONMENT, HOLDS_UNTIL_MS, WINDOW_CODE,
};

use crate::bench::{at_rest, settle, soon, Bench, Planted};
use crate::health::Stopped;
use crate::{
    about_node, connect, history, index, neighbours, organize, send, settings, status, transcript,
    window, workflows, Companion, Connection, Fault, Listing, Notice, Notices,
};

/// Every operation other than `status` and `settings`, each answered. A yes
/// taken back is `taking_a_yes_back_needs_no_server`'s.
async fn every_other(companion: &Companion) -> Vec<(&'static str, Result<(), Fault>)> {
    let threads = ThreadsInput {
        machines: None,
        shelf: Shelf::Active,
        cursor: None,
        limit: None,
    };
    let next = NextInput {
        machines: None,
        revision: 0,
        shelf: Shelf::Active,
        limit: None,
    };
    let change = OrganizeInput {
        environment_id: None,
        thread_id: "t1".to_owned(),
        change: OrganizeChange::Pin,
        snoozed_until_ms: None,
    };
    let keep = KeepInput {
        scope: KeepScope::All,
        project_id: None,
        drive: Some(DRIVE.to_owned()),
        readers_seen: Vec::new(),
    };
    let save = SaveInput {
        environment_id: None,
        thread_id: "t1".to_owned(),
    };
    let read_transcript = TranscriptInput {
        thread_id: "t1".to_owned(),
        environment_id: None,
        after_sequence: None,
    };
    let send_msg = SendInput {
        environment_id: None,
        thread_id: "t1".to_owned(),
        text: "hello".to_owned(),
        command_id: "cmd-1".to_owned(),
        message_id: None,
    };
    let stop_run = StopInput {
        environment_id: None,
        thread_id: "t1".to_owned(),
        command_id: Some("cmd-stop-1".to_owned()),
    };
    let place = WindowInput::default();
    let sign_in = WindowSignInInput { confirmed: true };
    let linked = NeighboursInput {
        environment_id: ENVIRONMENT.to_owned(),
        thread_id: "t1".to_owned(),
    };
    let about = AboutNodeInput {
        server: "https://hq.example".to_owned(),
        domain: "work".to_owned(),
        node_id: "01JN0000000000000000000001".to_owned(),
    };
    vec![
        (
            "threads",
            index::threads(companion, threads).await.map(drop),
        ),
        ("next", index::next(companion, next).await.map(drop)),
        (
            "organize",
            organize::organize(companion, change).await.map(drop),
        ),
        ("connect", connect::connect(companion).await.map(drop)),
        ("disconnect", connect::disconnect(companion).await.map(drop)),
        ("keep", history::keep(companion, keep).await.map(drop)),
        ("save", history::save(companion, save).await.map(drop)),
        (
            "transcript",
            transcript::transcript(companion, read_transcript)
                .await
                .map(drop),
        ),
        ("send", send::send(companion, send_msg).await.map(drop)),
        ("stop", send::stop(companion, stop_run).await.map(drop)),
        ("window", window::window(companion, place).await.map(drop)),
        (
            "window_sign_in",
            window::sign_in(companion, sign_in).await.map(drop),
        ),
        (
            "neighbours",
            neighbours::neighbours(companion, linked).await.map(drop),
        ),
        (
            "about_node",
            about_node::about_node(companion, about).await.map(drop),
        ),
    ]
}

fn facts(protocol: u32) -> Result<ServerFacts, CompanionError> {
    Script::default().facts.map(|facts| ServerFacts {
        version: "0.1.17".to_owned(),
        protocol,
        ..facts
    })
}

/// E01-REQ-03: while the switch is off the server is asked nothing, by
/// `status`, `settings` or any other operation, and the status says `off`.
#[tokio::test]
async fn the_switch_off_asks_the_server_nothing() {
    let bench = Bench::new(Script::connected());
    bench.switch.turn(false);
    let answer = status::status(&bench.companion).await;
    assert!(!answer.available && !answer.enabled && !answer.found);
    assert_eq!(answer.reason, Some(CompanionReason::Off));
    assert_eq!(answer.sentence, CompanionReason::Off.sentence());
    let shown = settings::settings(&bench.companion)
        .await
        .expect("settings");
    assert_eq!(shown.status, answer);
    assert!(shown.server.is_none() && shown.projects.is_empty() && shown.drives.is_empty());
    for (op, answer) in every_other(&bench.companion).await {
        assert_eq!(
            answer,
            Err(Fault::Unavailable(CompanionReason::Off)),
            "{op}"
        );
    }
    assert!(bench.fake.calls().is_empty(), "{:?}", bench.fake.calls());
}

/// E01-REQ-03: with no server composed, the status says the companion is not
/// available, switch on or off, and every other operation the same.
#[tokio::test]
async fn no_server_answers_unavailable() {
    let bench = Bench::over(Script::default(), |_| None);
    for on in [false, true] {
        bench.switch.turn(on);
        let answer = status::status(&bench.companion).await;
        assert!(!answer.available);
        assert_eq!(answer.enabled, on);
        assert_eq!(answer.reason, Some(CompanionReason::Unavailable));
        for (op, answer) in every_other(&bench.companion).await {
            assert_eq!(
                answer,
                Err(Fault::Unavailable(CompanionReason::Unavailable)),
                "{op}"
            );
        }
    }
    // Nothing to follow: the run ends at once instead of waiting for a switch.
    soon(Arc::clone(&bench.companion).follow(std::future::pending())).await;
}

/// CO/AD-2: a switch turned off while a probe waits drops the probe, asks
/// the server nothing more, and answers `off`.
#[tokio::test]
async fn the_switch_off_in_the_middle_of_a_probe_ends_it() {
    let bench = Bench::new(Script::connected());
    let hold = bench.fake.hold("probe");
    let companion = Arc::clone(&bench.companion);
    let asked = tokio::spawn(async move { status::status(&companion).await });
    soon(bench.fake.called("probe", 1)).await;
    bench.switch.turn(false);
    let answer = soon(asked).await.expect("the status");
    assert_eq!(answer.reason, Some(CompanionReason::Off));
    assert!(!answer.enabled && !answer.found);
    drop(hold);
    settle().await;
    assert_eq!(bench.fake.calls(), ["probe"], "no check after it");
    assert_eq!(bench.companion.environment(), None);
}

/// The same on disk: the probe of a server that finds itself through its home
/// has read one file when the switch goes off, and never reads the second. A
/// home is not read at all while the switch is off.
#[tokio::test]
async fn a_home_is_not_read_any_more_once_the_switch_goes_off() {
    let home = Arc::new(RecordedHome::new().expect("a home"));
    let bench = Bench::over(Script::connected(), |fake| {
        Some(Arc::new(fake.clone().at_home(Arc::clone(&home))))
    });
    bench.switch.turn(false);
    status::status(&bench.companion).await;
    settings::settings(&bench.companion)
        .await
        .expect("settings");
    every_other(&bench.companion).await;
    assert!(home.reads().is_empty(), "{:?}", home.reads());

    bench.switch.turn(true);
    let companion = Arc::clone(&bench.companion);
    let asked = tokio::spawn(async move { status::status(&companion).await });
    soon(home.reached()).await;
    bench.switch.turn(false);
    let answer = soon(asked).await.expect("the status");
    assert_eq!(answer.reason, Some(CompanionReason::Off));
    home.go_on();
    settle().await;
    assert_eq!(
        home.reads(),
        [std::path::Path::new("userdata/server-runtime.json")]
    );
    assert_eq!(bench.fake.calls(), ["probe"]);
}

/// The same between any two questions of an operation that asks several: the
/// one waiting is dropped, and the next is never asked.
#[tokio::test]
async fn the_switch_off_between_two_questions_asks_no_second() {
    for (held, before) in [
        ("check", vec!["check"]),
        ("window_session", vec!["check", "window_session"]),
    ] {
        let bench = Bench::new(Script::connected());
        let hold = bench.fake.hold(held);
        let companion = Arc::clone(&bench.companion);
        let asked =
            tokio::spawn(
                async move { window::sign_in(&companion, WindowSignInInput::default()).await },
            );
        soon(bench.fake.called(held, 1)).await;
        bench.switch.turn(false);
        assert_eq!(
            soon(asked).await.expect("the task"),
            Err(Fault::Unavailable(CompanionReason::Off))
        );
        drop(hold);
        settle().await;
        assert_eq!(bench.fake.calls(), before);
        assert!(bench.fake.commands().is_empty(), "no code was issued");
    }
}

/// An answer that comes together with the switch going off is not used.
#[tokio::test]
async fn an_answer_as_the_switch_goes_off_is_off() {
    let bench = Bench::new(Script::connected());
    let switch = bench.switch.clone();
    let answer = bench
        .companion
        .until_off(async move {
            switch.turn(false);
            "a secret"
        })
        .await;
    assert_eq!(answer, Err(CompanionReason::Off));
}

/// Every branch of `companion.status` with the switch on, the version always
/// through the redactor.
#[tokio::test]
async fn every_status_branch_answers_its_reason() {
    use CompanionReason as R;
    let answered = |facts, grant| Script {
        facts,
        grant,
        ..Script::default()
    };
    let valid = GrantState::Valid { expires_at_ms: 9 };
    let cases = [
        (
            answered(Err(CompanionError::NotRunning), valid.clone()),
            (false, false, R::NotRunning),
            vec!["probe"],
        ),
        (
            answered(Err(CompanionError::NotYours), valid.clone()),
            (false, false, R::NotYours),
            vec!["probe"],
        ),
        (
            answered(facts(1), valid.clone()),
            (true, false, R::WrongVersion),
            vec!["probe"],
        ),
        (
            answered(facts(2), valid),
            (true, true, R::NoConsent),
            vec!["probe", "check"],
        ),
        (
            answered(facts(2), GrantState::Revoked),
            (true, false, R::Revoked),
            vec!["probe", "check"],
        ),
        (
            answered(facts(2), GrantState::Expired),
            (true, false, R::NotConnected),
            vec!["probe", "check"],
        ),
        (
            answered(facts(2), GrantState::None),
            (true, false, R::NotConnected),
            vec!["probe", "check"],
        ),
    ];
    for (script, (found, connected, reason), calls) in cases {
        let bench = Bench::new(script);
        let answer = status::status(&bench.companion).await;
        assert!(answer.enabled);
        assert_eq!(answer.found, found, "{reason:?}");
        assert_eq!(answer.connected, connected, "{reason:?}");
        assert_eq!(answer.available, connected, "{reason:?}");
        assert_eq!(answer.reason, Some(reason));
        assert_eq!(answer.sentence, reason.sentence());
        assert_eq!(
            answer.version,
            found.then(|| "[0.1.17]".to_owned()),
            "{reason:?}"
        );
        assert_eq!(bench.fake.calls(), calls, "{reason:?}");
    }
}

fn drive(id: &str) -> DriveFacts {
    let (_, name) = id.rsplit_once('/').expect("a drive's id");
    DriveFacts {
        id: id.to_owned(),
        domain: "work".to_owned(),
        name: name.to_owned(),
        root: Some("/drives/work".into()),
        readers: Some(vec![
            Reader {
                id: "ana".to_owned(),
                name: "Ana".to_owned(),
                agent: false,
            },
            Reader {
                id: "scribe".to_owned(),
                name: "Scribe".to_owned(),
                agent: true,
            },
        ]),
        sessions: Some("60-sessions".to_owned()),
    }
}

const DRIVE: &str = "files:https://hq.example/work/files";

fn choice(scope: ConsentScope) -> Consent {
    Consent {
        scope,
        project_title: None,
        drive: DRIVE.to_owned(),
        readers: vec!["ana".to_owned()],
        since_ms: 7,
    }
}

/// What history says reaches `companion.status` as one closed reason, and a
/// home with choices and nothing against them is well.
#[tokio::test]
async fn history_reaches_the_status_as_its_reason() {
    let bench = Bench::new(Script::connected());
    let read = || status::status(&bench.companion);
    assert_eq!(read().await.history, HistoryState::NotChosen);
    bench
        .history
        .set_consent("another-home", &choice(ConsentScope::All))
        .expect("set");
    assert_eq!(read().await.reason, Some(CompanionReason::NoConsent));
    bench
        .history
        .set_consent(ENVIRONMENT, &choice(ConsentScope::All))
        .expect("set");
    let well = read().await;
    assert_eq!((well.history, well.reason), (HistoryState::Keeping, None));
    assert_eq!(well.sentence, "");
    for (why, reason) in [
        (Stopped::ReadersChanged, CompanionReason::ReadersChanged),
        (Stopped::ZoneNotKept, CompanionReason::ZoneNotKept),
        (Stopped::Disk, CompanionReason::Disk),
    ] {
        assert!(bench.companion.health().stopped(DRIVE, why), "news");
        assert!(!bench.companion.health().stopped(DRIVE, why), "no news");
        let answer = read().await;
        assert_eq!(answer.history, HistoryState::Stopped);
        assert_eq!(answer.reason, Some(reason));
        assert!(answer.connected, "keeper is connected all the same");
    }
    assert!(bench.companion.health().stopped("another", Stopped::Disk));
    assert!(bench.companion.health().well(DRIVE));
    assert_eq!(read().await.history, HistoryState::Keeping);
    // A connection that does not hold is said before what history does.
    bench
        .fake
        .script(|script| script.grant = GrantState::Revoked);
    bench.companion.health().stopped(DRIVE, Stopped::Disk);
    assert_eq!(read().await.reason, Some(CompanionReason::Revoked));
}

/// CO/AD-5: connect finds the server first, then takes one credential, and
/// says so; a refusal is the server's sentence through the redactor; both
/// sessions are given back, and one that could not be told of still is not
/// held.
#[tokio::test]
async fn connect_and_disconnect_reach_the_server_and_are_said() {
    let bench = Bench::new(Script::default());
    let connection = bench.companion.notices().connection();
    assert_eq!(*connection.borrow(), Connection::Unsaid);
    let answer = connect::connect(&bench.companion).await.expect("connected");
    assert!(answer.connected);
    assert_eq!(bench.fake.commands(), [Command::Issue]);
    assert_eq!(bench.fake.calls(), ["probe", "issue", "probe", "check"]);
    assert_eq!(*connection.borrow(), Connection::Connected);

    bench.fake.fail_next(
        "window_revoke",
        CompanionError::Refused(Refusal::new("No such session\nat x")),
    );
    let refused = connect::disconnect(&bench.companion)
        .await
        .expect_err("half of it failed");
    assert_eq!(
        refused,
        Fault::Refused("[No such session at x.]".to_owned())
    );
    assert_eq!(
        bench.fake.commands()[1..],
        [Command::WindowRevoke, Command::Revoke]
    );
    assert_eq!(*connection.borrow(), Connection::Disconnected);
    let answer = status::status(&bench.companion).await;
    assert_eq!(answer.reason, Some(CompanionReason::NotConnected));

    bench
        .companion
        .notices()
        .connection_is(Connection::Connected);
    bench.switch.turn(false);
    assert_eq!(
        connect::disconnect(&bench.companion).await,
        Err(Fault::Unavailable(CompanionReason::Off))
    );
    assert_eq!(
        *connection.borrow(),
        Connection::Connected,
        "nothing was given back"
    );
    bench.switch.turn(true);

    bench.fake.script(|script| script.facts = facts(3));
    assert_eq!(
        connect::connect(&bench.companion).await,
        Err(Fault::Unavailable(CompanionReason::WrongVersion))
    );
    assert_eq!(bench.fake.commands().len(), 3, "no credential asked for");
}

/// A switch turned off in the middle of a disconnect leaves it open whether
/// the credential is gone, and says so rather than either.
#[tokio::test]
async fn a_disconnect_cut_short_is_neither_connected_nor_not() {
    let bench = Bench::new(Script::connected());
    let notices = bench.companion.notices();
    notices.connection_is(Connection::Connected);
    let hold = bench.fake.hold("revoke");
    let companion = Arc::clone(&bench.companion);
    let asked = tokio::spawn(async move { connect::disconnect(&companion).await });
    soon(bench.fake.called("revoke", 1)).await;
    bench.switch.turn(false);
    assert_eq!(
        soon(asked).await.expect("the task"),
        Err(Fault::Unavailable(CompanionReason::Off))
    );
    drop(hold);
    assert_eq!(*notices.connection().borrow(), Connection::Unsaid);
}

/// CO/AD-8: going somewhere issues no code, whatever the place; a code is
/// issued the first time and after the 30 days without the person, and at
/// any other time only after their yes; and only while keeper is connected.
#[tokio::test]
async fn a_place_issues_no_code_and_a_code_is_asked_for_apart() {
    let bench = Bench::new(Script::connected());
    let to = |thread_id: Option<&str>, prompt: Option<&str>| WindowInput {
        thread_id: thread_id.map(str::to_owned),
        environment_id: None,
        prompt: prompt.map(str::to_owned),
        workflow_run_id: None,
        workflow_question_id: None,
    };
    for (input, ends) in [
        (to(None, None), "/"),
        (to(Some("t1"), None), "/thread/t1"),
        (to(Some("t1"), Some("")), "/thread/t1"),
        (to(Some("t1"), Some("  \t ")), "/thread/t1"),
        (
            to(Some("t1"), Some("write it")),
            "/thread/t1?prompt=write it",
        ),
        // As long as T3's own server takes one, in characters.
        (to(Some(&"é".repeat(512)), None), "é"),
        (to(None, Some("write it")), "/new?prompt=write it"),
        (to(None, Some("")), "/"),
        (to(None, Some("   ")), "/"),
    ] {
        let place = window::window(&bench.companion, input)
            .await
            .expect("a place");
        assert!(place.url.ends_with(ends), "{}", place.url);
        assert!(!place.url.contains(WINDOW_CODE));
        assert!(place.fresh);
    }
    assert!(bench.fake.commands().is_empty());
    for (input, field) in [
        (to(Some(" "), None), "threadId"),
        (to(Some(" "), Some("x")), "threadId"),
        (to(Some(&"x".repeat(513)), None), "threadId"),
        (
            to(None, Some(&"x".repeat(window::PROMPT_MAX + 1))),
            "prompt",
        ),
        (
            to(Some("t1"), Some(&"x".repeat(window::PROMPT_MAX + 1))),
            "prompt",
        ),
    ] {
        match window::window(&bench.companion, input).await {
            Err(Fault::Invalid { field: at, .. }) => assert_eq!(at, field),
            other => panic!("{other:?}"),
        }
    }

    let sign_in = |confirmed| window::sign_in(&bench.companion, WindowSignInInput { confirmed });
    let first = sign_in(false).await.expect("the first time");
    assert!(first.url.contains(WINDOW_CODE));
    assert_eq!(sign_in(false).await, Err(Fault::AskFirst));
    sign_in(true).await.expect("the person said yes");
    assert_eq!(
        bench.fake.commands(),
        [Command::WindowCode, Command::WindowCode]
    );
    bench.clock.set(HOLDS_UNTIL_MS);
    sign_in(false).await.expect("the 30 days have passed");
    bench
        .fake
        .script(|script| script.window = WindowSession::Expired);
    sign_in(false)
        .await
        .expect("so the server's own clock says");
    bench.fake.script(|script| script.grant = GrantState::None);
    assert_eq!(
        sign_in(true).await,
        Err(Fault::Unavailable(CompanionReason::NotConnected))
    );
    assert_eq!(bench.fake.commands().len(), 4);
}

/// CV/AD-5, C2-REQ-06, C2-REQ-08: linked environment threads pass through
/// `/linked/<via>/<environment>/<thread>?connect=true` on loopback, validate
/// `environmentId`, and surface unpaired-link and asleep-machine refusals.
#[tokio::test]
async fn a_linked_conversation_validates_and_maps_refusals() {
    let bench = Bench::new(Script::connected());
    let place = window::window(
        &bench.companion,
        WindowInput {
            thread_id: Some("t-remote".to_owned()),
            environment_id: Some("env-peer".to_owned()),
            prompt: Some("check logs".to_owned()),
            ..WindowInput::default()
        },
    )
    .await
    .expect("linked place");
    assert!(
        place
            .url
            .ends_with("/linked/env-fake/env-peer/t-remote?connect=true&prompt=check logs"),
        "{}",
        place.url
    );

    // Invalid environmentId or environmentId without threadId is refused.
    for input in [
        WindowInput {
            thread_id: None,
            environment_id: Some("env-peer".to_owned()),
            prompt: None,
            ..WindowInput::default()
        },
        WindowInput {
            thread_id: Some("t-remote".to_owned()),
            environment_id: Some("..".to_owned()),
            prompt: None,
            ..WindowInput::default()
        },
        WindowInput {
            thread_id: Some("t-remote".to_owned()),
            environment_id: Some("env/slash".to_owned()),
            prompt: None,
            ..WindowInput::default()
        },
    ] {
        match window::window(&bench.companion, input).await {
            Err(Fault::Invalid { field, .. }) => assert_eq!(field, "environmentId"),
            other => panic!("expected invalid environmentId, got {other:?}"),
        }
    }

    // Unpaired link and asleep machine refusals map to distinct Faults and OpErrors.
    bench.fake.script(|script| {
        script
            .linked_errors
            .insert("env-unpaired".to_owned(), CompanionError::LinkNotPaired);
        script
            .linked_errors
            .insert("env-asleep".to_owned(), CompanionError::PeerUnreachable);
    });
    let unpaired = window::window(
        &bench.companion,
        WindowInput {
            thread_id: Some("t-1".to_owned()),
            environment_id: Some("env-unpaired".to_owned()),
            prompt: None,
            ..WindowInput::default()
        },
    )
    .await
    .expect_err("unpaired link");
    assert_eq!(unpaired, Fault::LinkNotPaired);
    let err = crate::module::op_error(unpaired);
    assert_eq!(err.reason, keeper_companion_api::LINK_NOT_PAIRED);
    assert!(err.detail.contains("Settings"), "{}", err.detail);

    let asleep = window::window(
        &bench.companion,
        WindowInput {
            thread_id: Some("t-1".to_owned()),
            environment_id: Some("env-asleep".to_owned()),
            prompt: None,
            ..WindowInput::default()
        },
    )
    .await
    .expect_err("asleep machine");
    assert_eq!(asleep, Fault::PeerUnreachable);
    let err = crate::module::op_error(asleep);
    assert_eq!(err.reason, keeper_companion_api::PEER_UNREACHABLE);
    assert!(err.detail.contains("asleep"), "{}", err.detail);
}

/// CO/AD-8: a window is its connection's first until one was signed in, and
/// again once keeper gave the connection back or took another: whatever is
/// still on the device then is not this connection's. One whose 30 days
/// passed is not.
#[tokio::test]
async fn a_window_is_its_connections_first_until_it_was_signed_in() {
    let bench = Bench::new(Script::connected());
    let fresh = || async {
        let place = window::window(&bench.companion, WindowInput::default()).await;
        place.expect("a place").fresh
    };
    let sign_in = || async {
        let input = WindowSignInInput { confirmed: true };
        window::sign_in(&bench.companion, input)
            .await
            .expect("a code");
    };
    assert!(fresh().await);
    sign_in().await;
    assert!(!fresh().await);
    bench
        .fake
        .script(|script| script.window = WindowSession::Expired);
    assert!(!fresh().await);
    connect::connect(&bench.companion).await.expect("connected");
    assert!(fresh().await);
    sign_in().await;
    connect::disconnect(&bench.companion).await.expect("gone");
    assert!(fresh().await);
}

/// E01-REQ-16: Settings reads what was found, the open projects by title
/// through the redactor, what was chosen with what stops it, and the drives
/// with who reads them.
#[tokio::test]
async fn settings_shows_what_was_found_chosen_and_who_reads() {
    let bench = Bench::new(Script::connected());
    let project = |id: &str, title: &str, archived| ProjectRecord {
        id: id.to_owned(),
        title: title.to_owned(),
        workspace_root: Some(format!("/somewhere/deep/{id}")),
        pinned_at_ms: None,
        archived,
    };
    bench.companion.listing(|listing| {
        listing.replace(
            Snapshot {
                environment_id: ENVIRONMENT.to_owned(),
                projects: vec![
                    project("p1", "Zebra", false),
                    project("p2", "Apple", false),
                    project("p3", "Gone", true),
                ],
                ..Snapshot::default()
            },
            1_000,
        );
    });
    let mut unknown = drive("files:https://hq.example/work/archive");
    (unknown.readers, unknown.sessions) = (None, None);
    bench.drives.set(vec![drive(DRIVE), unknown]);
    bench.drives.keep(DRIVE, "60-sessions/active");
    bench
        .history
        .set_consent(ENVIRONMENT, &choice(ConsentScope::Project("p1".to_owned())))
        .expect("set");
    bench
        .companion
        .health()
        .stopped(DRIVE, Stopped::ReadersChanged);
    let shown = settings::settings(&bench.companion)
        .await
        .expect("settings");
    assert_eq!(shown.status.reason, Some(CompanionReason::ReadersChanged));
    let server = shown.server.expect("a server");
    assert_eq!(server.origin, "http://127.0.0.1:1");
    assert_eq!(server.access_ends_at_ms, Some(HOLDS_UNTIL_MS));
    let titles: Vec<(&str, Option<&str>)> = shown
        .projects
        .iter()
        .map(|p| (p.title.as_str(), p.folder.as_deref()))
        .collect();
    assert_eq!(
        titles,
        [("[Apple]", Some("[p2]")), ("[Zebra]", Some("[p1]"))]
    );
    let keys: Vec<&str> = shown.projects.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(
        keys,
        [format!("{ENVIRONMENT}/p2"), format!("{ENVIRONMENT}/p1")],
        "as a session's README binds each"
    );
    let choice = &shown.choices[0];
    assert_eq!(
        (choice.scope, choice.project_id.as_deref(), choice.stopped),
        (
            KeepScope::Project,
            Some("p1"),
            Some(CompanionReason::ReadersChanged)
        )
    );
    assert_eq!(choice.readers_seen, ["ana"]);
    let readers = shown.drives[0].readers.as_ref().expect("known");
    assert_eq!(
        (readers[1].name.as_str(), readers[1].agent),
        ("Scribe", true)
    );
    assert!(shown.drives[0].sessions_kept);
    assert_eq!(shown.drives[1].readers, None, "not known is not nobody");
    assert!(!shown.drives[1].sessions_kept);

    bench.drives.let_go(DRIVE);
    bench.drives.keep(DRIVE, "60-sessions/archive");
    let shown = settings::settings(&bench.companion)
        .await
        .expect("settings");
    assert!(
        !shown.drives[0].sessions_kept,
        "a new session would not be kept"
    );
}

/// The status's reason and the choices' scopes and dates `settings` shows.
async fn told(
    companion: &Companion,
) -> (
    Option<CompanionReason>,
    Vec<(KeepScope, Option<String>, u64)>,
) {
    let shown = settings::settings(companion).await.expect("settings");
    let choices = shown.choices.into_iter();
    (
        shown.status.reason,
        choices
            .map(|choice| (choice.scope, choice.project_id, choice.since_ms))
            .collect(),
    )
}

fn take_back(scope: ConsentScope) -> KeepInput {
    let (scope, project_id) = match scope {
        ConsentScope::All => (KeepScope::All, None),
        ConsentScope::Project(id) => (KeepScope::Project, Some(id)),
    };
    KeepInput {
        scope,
        project_id,
        drive: None,
        readers_seen: Vec::new(),
    }
}

/// E01-REQ-16, CO/AD-13: what the person chose is told, and a yes taken back,
/// in every state: with the switch off, no server composed, none running, one
/// that is not theirs or not of keeper's version, and while keeper holds no
/// credential or one taken back in the server. The server is asked nothing of
/// it, and nothing while the switch is off.
#[tokio::test]
async fn taking_a_yes_back_needs_no_server() {
    use CompanionReason as R;
    let project = || ConsentScope::Project("p1".to_owned());
    let failing = |error| Script {
        facts: Err(error),
        ..Script::connected()
    };
    let granted = |grant| Script {
        grant,
        ..Script::connected()
    };
    let states: Vec<(R, Script, bool, bool)> = vec![
        (R::Off, Script::connected(), false, true),
        (R::Unavailable, Script::connected(), true, false),
        (
            R::NotRunning,
            failing(CompanionError::NotRunning),
            true,
            true,
        ),
        (R::NotYours, failing(CompanionError::NotYours), true, true),
        (
            R::WrongVersion,
            Script {
                facts: facts(3),
                ..Script::connected()
            },
            true,
            true,
        ),
        (R::NotConnected, granted(GrantState::None), true, true),
        (R::Revoked, granted(GrantState::Revoked), true, true),
    ];
    for (reason, script, on, composed) in states {
        let bench = Bench::over(script, |fake| {
            composed.then(|| Arc::new(fake.clone()) as Arc<_>)
        });
        bench.switch.turn(on);
        bench.drives.set(vec![drive(DRIVE)]);
        for scope in [project(), ConsentScope::All] {
            bench
                .history
                .set_consent(ENVIRONMENT, &choice(scope))
                .expect("set");
        }
        let both = vec![
            (KeepScope::Project, Some("p1".to_owned()), 7),
            (KeepScope::All, None, 7),
        ];
        assert_eq!(told(&bench.companion).await, (Some(reason), both.clone()));
        let shown = settings::settings(&bench.companion)
            .await
            .expect("settings");
        assert_eq!(shown.drives[0].id, DRIVE, "{reason:?}: the drive is named");
        assert!(shown.projects.is_empty(), "{reason:?}");

        let mut heard = bench.companion.notices().subscribe();
        let status = history::keep(&bench.companion, take_back(project()))
            .await
            .expect("taken back");
        assert_eq!(status.reason, Some(reason));
        assert_eq!(soon(heard.next()).await, Notice::HistoryChanged);
        assert_eq!(told(&bench.companion).await.1, both[1..], "{reason:?}");
        // Taken back already: nothing is left to do.
        history::keep(&bench.companion, take_back(project()))
            .await
            .expect("said again");
        history::keep(&bench.companion, take_back(ConsentScope::All))
            .await
            .expect("taken back");
        assert_eq!(told(&bench.companion).await, (Some(reason), Vec::new()));
        assert_eq!(bench.history.consents(ENVIRONMENT), Ok(Vec::new()));
        if !on {
            assert!(bench.fake.calls().is_empty(), "{:?}", bench.fake.calls());
        }
    }
}

/// A project chosen by itself is told by its name while the server says
/// nothing of it: as it was called at the yes, and as the server calls it since,
/// one chosen by an earlier keeper among them. A yes taken back meanwhile does
/// not come back with a name.
#[tokio::test]
async fn a_chosen_project_keeps_its_name_while_the_server_is_away() {
    let project = |id: &str, title: &str| ProjectRecord {
        id: id.to_owned(),
        title: title.to_owned(),
        workspace_root: None,
        pinned_at_ms: None,
        archived: false,
    };
    let bench = Bench::new(Script {
        projects: vec![project("p1", " Harbor plan "), project("mcp:2", "Ferry")],
        ..Script::connected()
    });
    bench.drives.set(vec![drive(DRIVE)]);
    let titles = || async {
        let shown = settings::settings(&bench.companion).await;
        let choices = shown.expect("settings").choices.into_iter();
        choices
            .map(|choice| (choice.project_id, choice.project_title))
            .collect::<Vec<_>>()
    };
    let told = |id: &str, title: Option<&str>| (Some(id.to_owned()), title.map(str::to_owned));
    // An earlier keeper kept no name.
    let mut earlier = choice(ConsentScope::Project("mcp:2".to_owned()));
    earlier.readers = vec!["ana".to_owned(), "scribe".to_owned()];
    bench
        .history
        .set_consent(ENVIRONMENT, &earlier)
        .expect("set");
    assert_eq!(titles().await, [told("mcp:2", None)]);

    let running = bench.companion.start();
    soon(bench.fake.called("watch", 1)).await;
    settle().await;
    let yes = |scope, project_id: Option<&str>| KeepInput {
        scope,
        project_id: project_id.map(str::to_owned),
        drive: Some(DRIVE.to_owned()),
        readers_seen: vec!["ana".to_owned(), "scribe".to_owned()],
    };
    for input in [
        yes(KeepScope::Project, Some("p1")),
        yes(KeepScope::All, None),
    ] {
        history::keep(&bench.companion, input).await.expect("kept");
    }
    let mut named = Vec::new();
    for _ in 0..500 {
        named = titles().await;
        if named[0].1.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let mut all = vec![
        told("mcp:2", Some("[Ferry]")),
        told("p1", Some("[Harbor plan]")),
        (None, None),
    ];
    assert_eq!(named, all, "clean, and every project has no name");

    // Called something else while keeper follows, with no new list.
    bench
        .fake
        .send(Change::Project(project("mcp:2", "Night ferry")));
    all[0] = told("mcp:2", Some("[Night ferry]"));
    for _ in 0..500 {
        named = titles().await;
        if named == all {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(named, all);

    // With the server away, and with the switch off.
    bench
        .fake
        .script(|script| script.facts = Err(CompanionError::NotRunning));
    assert_eq!(titles().await, all);
    bench.companion.stop(running).await;
    bench.switch.turn(false);
    assert_eq!(titles().await, all);

    // Its name comes late for one taken back.
    let scope = ConsentScope::Project("p1".to_owned());
    assert_eq!(bench.history.remove_consent(ENVIRONMENT, &scope), Ok(true));
    bench
        .history
        .name_project(ENVIRONMENT, "p1", "Harbor")
        .expect("nothing to name");
    assert_eq!(titles().await.len(), 2);
}

/// Two homes' choices, and no server to say which is meant: the newer of each
/// scope is told, and taking it back takes back both. Once a home is found,
/// only its own is told and taken back.
#[tokio::test]
async fn a_yes_is_taken_back_in_every_home_while_none_is_found() {
    let bench = Bench::new(Script::connected());
    let all = |since_ms| Consent {
        since_ms,
        ..choice(ConsentScope::All)
    };
    let set = |home: &str, since_ms| {
        bench
            .history
            .set_consent(home, &all(since_ms))
            .expect("set");
    };
    set("another-home", 9);
    set(ENVIRONMENT, 7);
    bench.switch.turn(false);
    let told_all = |since_ms| vec![(KeepScope::All, None, since_ms)];
    assert_eq!(told(&bench.companion).await.1, told_all(9));
    history::keep(&bench.companion, take_back(ConsentScope::All))
        .await
        .expect("taken back");
    assert_eq!(bench.history.homes(), Ok(Vec::new()));

    set("another-home", 9);
    set(ENVIRONMENT, 7);
    bench.switch.turn(true);
    assert_eq!(told(&bench.companion).await.1, told_all(7));
    // The home stays known while the server does not run.
    bench
        .fake
        .script(|script| script.facts = Err(CompanionError::NotRunning));
    assert_eq!(told(&bench.companion).await.1, told_all(7));
    history::keep(&bench.companion, take_back(ConsentScope::All))
        .await
        .expect("taken back");
    assert_eq!(bench.history.homes(), Ok(vec!["another-home".to_owned()]));
}

fn row(id: &str) -> ThreadRecord {
    ThreadRecord {
        id: id.to_owned(),
        project_id: "p1".to_owned(),
        ..ThreadRecord::default()
    }
}

/// The start and stop hooks: the run follows the switch, a stop is quick,
/// what was read of the server is forgotten and what history remembers is
/// not, and a page that waits is told.
#[tokio::test(start_paused = true)]
async fn the_run_starts_and_stops_with_the_switch() {
    let bench = Bench::new(Script::connected());
    bench.switch.turn(false);
    let (quit, told) = tokio::sync::oneshot::channel::<()>();
    let follower = tokio::spawn(Arc::clone(&bench.companion).follow(async move {
        let _ = told.await;
    }));
    settle().await;
    assert!(bench.fake.calls().is_empty());

    bench.switch.turn(true);
    settle().await;
    let companion = &bench.companion;
    companion.probe().await.expect("found");
    companion.listing(|listing| {
        listing.replace(
            Snapshot {
                sequence: 4,
                threads: vec![row("t1")],
                ..Snapshot::default()
            },
            1_000,
        );
        listing.set_live(true, 1_000);
    });
    companion.health().stopped(DRIVE, Stopped::Disk);
    let written = Written {
        drive: DRIVE.to_owned(),
        session: "60-sessions/active/2026-12-22-demo".to_owned(),
        file: "conversations/a b.md".to_owned(),
        part: 1,
        sha256: "00".repeat(32),
        through: "m1".to_owned(),
        yes_ms: 1,
    };
    bench
        .history
        .put_written(ENVIRONMENT, "t1", &written)
        .expect("put");
    assert_eq!(
        companion.saved("t1").as_deref(),
        Some("keeper://d/work/path/60-sessions/active/2026-12-22-demo/conversations/a%20b.md")
    );
    assert_eq!(companion.saved("t2"), None);

    // A page is told that the list is live no more once the run lets go of the
    // server, and once again when the stop has forgotten what was read. What is
    // there is looked at in the midst of each telling, before anybody runs.
    let found: Arc<Mutex<Vec<bool>>> = Arc::default();
    companion.notices().look_when_moved({
        let (companion, found) = (Arc::downgrade(companion), Arc::clone(&found));
        move || {
            let companion = companion.upgrade().expect("it is there");
            let known = companion.environment().is_some() || companion.health().of(DRIVE).is_some();
            found.lock().expect("not poisoned").push(known);
        }
    });
    let seen = companion.notices().revision();
    let waiting = tokio::spawn({
        let companion = Arc::clone(companion);
        async move { companion.notices().passes(seen).await }
    });
    settle().await;
    bench.switch.turn(false);
    soon(waiting).await.expect("told of the stop");
    soon(async {
        while companion.environment().is_some() || companion.health().of(DRIVE).is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    at_rest().await;
    assert_eq!(
        found.lock().expect("not poisoned").last(),
        Some(&false),
        "it is told after all is forgotten"
    );
    assert_eq!(companion.environment(), None);
    companion.listing(|listing| {
        assert_eq!(listing.threads().count(), 0);
        assert!(!listing.live());
    });
    assert_eq!(companion.health().of(DRIVE), None);
    assert!(bench
        .history
        .written(ENVIRONMENT, "t1")
        .expect("read")
        .is_some());

    bench.switch.turn(true);
    settle().await;
    drop(quit);
    soon(follower).await.expect("the follower ends");
}

/// A run that does not stop by itself is ended within the second the switch
/// has.
#[tokio::test(start_paused = true)]
async fn a_task_that_does_not_stop_is_ended() {
    let bench = Bench::new(Script::connected());
    let mut running = bench.companion.start();
    let stuck = FakeCompanionServer::default();
    let watch = stuck.watch(0);
    running.push(tokio::spawn(async move {
        let _watch = watch;
        std::future::pending::<()>().await;
    }));
    assert_eq!(stuck.watching(), 1);
    let from = tokio::time::Instant::now();
    bench.companion.stop(running).await;
    assert!(from.elapsed() < Duration::from_secs(1));
    assert_eq!(stuck.watching(), 0, "its connection was dropped with it");
}

/// The listing is the server's: a snapshot replaces it, a change is applied
/// once and never backwards, and projects only the archive names are kept.
#[test]
fn the_listing_follows_the_server_and_never_goes_back() {
    let mut listing = Listing::default();
    assert_eq!(listing.as_of_ms(), None);
    listing.replace(
        Snapshot {
            sequence: 5,
            threads: vec![
                row("t1"),
                ThreadRecord {
                    subagent_of: Some("t1".to_owned()),
                    ..row("s1")
                },
            ],
            older_settled: 3,
            ..Snapshot::default()
        },
        10,
    );
    assert_eq!((listing.sequence(), listing.older_settled()), (5, 3));
    assert_eq!((listing.subagents("t1"), listing.subagents("s1")), (1, 0));
    let renamed = ThreadRecord {
        title: "new".to_owned(),
        ..row("t1")
    };
    assert!(listing.apply(6, Change::Row(Box::new(renamed)), 11));
    assert!(!listing.apply(5, Change::Row(Box::new(row("t1"))), 12));
    assert_eq!(listing.thread("t1").expect("kept").title, "new");
    assert!(listing.apply(7, Change::RowGone("s1".to_owned()), 13));
    assert_eq!(listing.subagents("t1"), 0);
    listing.add_projects(vec![ProjectRecord {
        id: "p9".to_owned(),
        title: "Only in the archive".to_owned(),
        workspace_root: None,
        pinned_at_ms: None,
        archived: true,
    }]);
    assert!(listing.project("p9").is_some());
    assert!(listing.apply(8, Change::ProjectGone("p9".to_owned()), 14));
    assert!(listing.project("p9").is_none());
    listing.set_live(true, 20);
    listing.set_live(false, 21);
    listing.set_live(false, 99);
    assert_eq!(
        listing.as_of_ms(),
        Some(21),
        "its age counts from when it stopped being live"
    );
}

/// A listener that fell behind is told to look at everything, and never
/// misses that the person disconnected; a page waits only for a revision it
/// has not seen.
#[tokio::test]
async fn a_slow_listener_is_told_to_look_again() {
    let notices = Notices::default();
    let mut slow = notices.subscribe();
    let mut connection = notices.connection();
    notices.connection_is(Connection::Connected);
    notices.connection_is(Connection::Disconnected);
    for n in 0..300 {
        notices.say(Notice::Saved {
            thread_id: n.to_string(),
        });
    }
    assert_eq!(slow.next().await, Notice::Listed);
    assert!(matches!(slow.next().await, Notice::Saved { .. }));
    soon(connection.changed()).await.expect("told");
    assert_eq!(*connection.borrow_and_update(), Connection::Disconnected);
    notices.connection_is(Connection::Disconnected);
    soon(connection.changed())
        .await
        .expect("said again is news");
    let first = notices.moved();
    assert_eq!(notices.passes(0).await, first);
    let waiting = notices.passes(first);
    tokio::pin!(waiting);
    assert!(futures_util::poll!(waiting.as_mut()).is_pending());
    assert_eq!(notices.moved(), waiting.await);
}

/// C2-REQ-10, C2-REQ-12: `companion.send` carries one command id (reused on
/// retry), validates inputs, and `companion.stop` dispatches a stop command.
#[tokio::test]
async fn send_and_stop_validate_and_carry_one_command_id() {
    let bench = Bench::new(Script {
        threads: vec![ThreadRecord {
            id: "t1".to_owned(),
            project_id: "p1".to_owned(),
            title: "Chat".to_owned(),
            ..ThreadRecord::default()
        }],
        ..Script::connected()
    });

    for (input, field) in [
        (
            SendInput {
                environment_id: None,
                thread_id: " ".to_owned(),
                text: "hi".to_owned(),
                command_id: "cmd-1".to_owned(),
                message_id: None,
            },
            "threadId",
        ),
        (
            SendInput {
                environment_id: None,
                thread_id: "t1".to_owned(),
                text: "   ".to_owned(),
                command_id: "cmd-1".to_owned(),
                message_id: None,
            },
            "text",
        ),
        (
            SendInput {
                environment_id: None,
                thread_id: "t1".to_owned(),
                text: "hi".to_owned(),
                command_id: " ".to_owned(),
                message_id: None,
            },
            "commandId",
        ),
        (
            SendInput {
                environment_id: None,
                thread_id: "t1".to_owned(),
                text: "x".repeat(send::SEND_TEXT_MAX + 1),
                command_id: "cmd-1".to_owned(),
                message_id: None,
            },
            "text",
        ),
    ] {
        match send::send(&bench.companion, input).await {
            Err(Fault::Invalid { field: at, .. }) => assert_eq!(at, field),
            other => panic!("expected invalid {field}, got {other:?}"),
        }
    }

    let first = send::send(
        &bench.companion,
        SendInput {
            environment_id: None,
            thread_id: "t1".to_owned(),
            text: "Hello agent".to_owned(),
            command_id: "cmd-fixed".to_owned(),
            message_id: Some("msg-fixed".to_owned()),
        },
    )
    .await
    .expect("sent");
    assert_eq!(first.command_id, "cmd-fixed");
    assert_eq!(first.message_id, "msg-fixed");

    // Retrying with the exact same commandId returns the original sequence.
    let retry = send::send(
        &bench.companion,
        SendInput {
            environment_id: None,
            thread_id: "t1".to_owned(),
            text: "Hello agent".to_owned(),
            command_id: "cmd-fixed".to_owned(),
            message_id: Some("msg-fixed".to_owned()),
        },
    )
    .await
    .expect("idempotent retry");
    assert_eq!(retry.sequence, first.sequence);

    let stopped = send::stop(
        &bench.companion,
        StopInput {
            environment_id: None,
            thread_id: "t1".to_owned(),
            command_id: Some("cmd-stop".to_owned()),
        },
    )
    .await
    .expect("stopped");
    assert!(stopped.sequence > first.sequence);
    assert!(bench.fake.commands().contains(&Command::Stop {
        thread_id: "t1".to_owned(),
        command_id: "cmd-stop".to_owned(),
    }));
}

/// C2-REQ-11, C2-REQ-12: `companion.transcript` returns a redacted snapshot on
/// opening, streams live text deltas and pending approvals via long poll, and
/// stops immediately when the device switch turns off.
#[tokio::test]
async fn transcript_streams_redacted_snapshot_and_live_deltas() {
    let mut script = Script::connected();
    script.thread_snapshots.insert(
        "t1".to_owned(),
        ThreadSnapshot {
            thread_id: "t1".to_owned(),
            title: "Plan".to_owned(),
            sequence: 10,
            run_id: Some("run-1".to_owned()),
            run_phase: RunPhase::Running,
            last_error: None,
            pending: None,
            waiting: Vec::new(),
            items: vec![
                ThreadItem::Message {
                    id: "u1".to_owned(),
                    role: Role::Person,
                    text: "Check status".to_owned(),
                    streaming: false,
                    at_ms: 100,
                    inherited: false,
                    attachments: Vec::new(),
                },
                ThreadItem::ToolCall(ToolCallRecord {
                    id: "tc1".to_owned(),
                    name: "command_execution".to_owned(),
                    title: Some("git status".to_owned()),
                    status: ToolCallStatus::Completed,
                    at_ms: 101,
                }),
            ],
        },
    );
    let bench = Bench::new(script);

    let mut cur = transcript::transcript(
        &bench.companion,
        TranscriptInput {
            thread_id: "t1".to_owned(),
            environment_id: None,
            after_sequence: None,
        },
    )
    .await
    .expect("opening snapshot");
    assert!(cur.reset);
    assert_eq!(cur.title, "[Plan]", "redactor ran on title");
    assert!(cur.sequence >= 10);
    assert_eq!(cur.items.len(), 2);
    if !cur.live {
        cur = soon(transcript::transcript(
            &bench.companion,
            TranscriptInput {
                thread_id: "t1".to_owned(),
                environment_id: None,
                after_sequence: Some(cur.sequence),
            },
        ))
        .await
        .expect("live transition");
    }
    assert!(cur.live);

    // Start a long-poll waiting for deltas past the current sequence.
    let companion = Arc::clone(&bench.companion);
    let after_open = cur.sequence;
    let polling = tokio::spawn(async move {
        transcript::transcript(
            &companion,
            TranscriptInput {
                thread_id: "t1".to_owned(),
                environment_id: None,
                after_sequence: Some(after_open),
            },
        )
        .await
    });
    settle().await;

    bench.fake.thread_delta(
        "t1",
        ThreadDelta::TextDelta {
            message_id: "a1".to_owned(),
            offset: 0,
            chunk: "Streaming reply".to_owned(),
            done: false,
        },
    );
    bench.fake.thread_delta(
        "t1",
        ThreadDelta::PendingApproval(Some(PendingApproval {
            request_id: "req-1".to_owned(),
            kind: Pending::Approval,
            label: Some("command".to_owned()),
            prompt: Some("rm -rf /tmp/x".to_owned()),
            at_ms: 200,
        })),
    );

    let next = soon(polling).await.expect("join").expect("incremental");
    assert!(!next.reset);
    assert!(next.sequence > after_open);
    assert!(!next.events.is_empty());

    // Turning the switch off cancels any waiting long-poll and drops streams.
    let companion = Arc::clone(&bench.companion);
    let after = next.sequence;
    let waiting_poll = tokio::spawn(async move {
        transcript::transcript(
            &companion,
            TranscriptInput {
                thread_id: "t1".to_owned(),
                environment_id: None,
                after_sequence: Some(after),
            },
        )
        .await
    });
    settle().await;
    bench.switch.turn(false);
    assert_eq!(
        soon(waiting_poll).await.expect("join"),
        Err(Fault::Unavailable(CompanionReason::Off))
    );
    transcript::stopped(&bench.companion);
}

/// Review #1: T3 `offset` counts UTF-16 code units (JS string length).
/// Polish text and emoji across several chunks, repeated chunks, past-end
/// offsets and offsets inside a surrogate pair must never lose text before them.
#[tokio::test]
async fn transcript_counts_utf16_offsets_for_polish_and_emoji_chunks() {
    use crate::bench::Planted;
    use keeper_companion_api::{TranscriptDeltaVm, TranscriptItemVm};

    let mut script = Script::connected();
    script.thread_snapshots.insert(
        "t-utf16".to_owned(),
        ThreadSnapshot {
            thread_id: "t-utf16".to_owned(),
            title: "Polish".to_owned(),
            sequence: 1,
            run_id: Some("r1".to_owned()),
            run_phase: RunPhase::Running,
            last_error: None,
            pending: None,
            waiting: Vec::new(),
            items: Vec::new(),
        },
    );
    let bench = Bench::redacting(script, Arc::new(Planted(Vec::new())));

    let opening = transcript::transcript(
        &bench.companion,
        TranscriptInput {
            thread_id: "t-utf16".to_owned(),
            environment_id: None,
            after_sequence: None,
        },
    )
    .await
    .expect("opening");

    // "zaż" = 3 UTF-16 units (4 UTF-8 bytes), "ółć" = 3 UTF-16 units (6 UTF-8 bytes),
    // " 😀" = 3 UTF-16 units (1 + 2 surrogate pair), " gęślą 🚀!" = 10 UTF-16 units.
    bench.fake.thread_delta(
        "t-utf16",
        ThreadDelta::TextDelta {
            message_id: "m1".to_owned(),
            offset: 0,
            chunk: "zaż".to_owned(),
            done: false,
        },
    );
    bench.fake.thread_delta(
        "t-utf16",
        ThreadDelta::TextDelta {
            message_id: "m1".to_owned(),
            offset: 3,
            chunk: "ółć".to_owned(),
            done: false,
        },
    );
    // Repeated chunk at UTF-16 offset 3 must not truncate or duplicate.
    bench.fake.thread_delta(
        "t-utf16",
        ThreadDelta::TextDelta {
            message_id: "m1".to_owned(),
            offset: 3,
            chunk: "ółć".to_owned(),
            done: false,
        },
    );
    bench.fake.thread_delta(
        "t-utf16",
        ThreadDelta::TextDelta {
            message_id: "m1".to_owned(),
            offset: 6,
            chunk: " 😀".to_owned(),
            done: false,
        },
    );
    // Offset inside the surrogate pair of '😀' (starts at 7, len 2 -> 8 is mid-pair):
    // must keep "zażółć 😀" intact.
    bench.fake.thread_delta(
        "t-utf16",
        ThreadDelta::TextDelta {
            message_id: "m1".to_owned(),
            offset: 8,
            chunk: " gęślą".to_owned(),
            done: false,
        },
    );
    // Offset past the end must append without dropping anything before it.
    bench.fake.thread_delta(
        "t-utf16",
        ThreadDelta::TextDelta {
            message_id: "m1".to_owned(),
            offset: 999,
            chunk: " jaźń 🚀!".to_owned(),
            done: true,
        },
    );
    settle().await;

    let next = soon(transcript::transcript(
        &bench.companion,
        TranscriptInput {
            thread_id: "t-utf16".to_owned(),
            environment_id: None,
            after_sequence: Some(opening.sequence),
        },
    ))
    .await
    .expect("incremental");

    // Incremental response must carry one message_updated with the full assembled Polish + emoji text.
    let updated: Vec<&str> = next
        .events
        .iter()
        .filter_map(|e| match &e.delta {
            TranscriptDeltaVm::MessageUpdated { id, text, .. } if id == "m1" => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(updated, vec!["zażółć 😀 gęślą jaźń 🚀!"]);

    // Opening snapshot on a fresh read must hold the same text.
    let reread = transcript::transcript(
        &bench.companion,
        TranscriptInput {
            thread_id: "t-utf16".to_owned(),
            environment_id: None,
            after_sequence: None,
        },
    )
    .await
    .expect("reread");
    assert!(matches!(
        reread.items.first(),
        Some(TranscriptItemVm::Message { text, .. }) if text == "zażółć 😀 gęślą jaźń 🚀!"
    ));
}

/// Review #2: a secret split over two chunks is redacted over the whole message
/// and emitted as one `message_updated` at its last change's place in the events.
#[tokio::test]
async fn transcript_redacts_secret_split_across_two_chunks() {
    use crate::bench::Planted;
    use keeper_companion_api::TranscriptDeltaVm;

    let mut script = Script::connected();
    script.thread_snapshots.insert(
        "t-secret".to_owned(),
        ThreadSnapshot {
            thread_id: "t-secret".to_owned(),
            title: "Secrets".to_owned(),
            sequence: 1,
            run_id: Some("r1".to_owned()),
            run_phase: RunPhase::Running,
            last_error: None,
            pending: None,
            waiting: Vec::new(),
            items: Vec::new(),
        },
    );
    let secret = "sk-split-secret-4242";
    let bench = Bench::redacting(script, Arc::new(Planted(vec![secret.to_owned()])));

    let opening = transcript::transcript(
        &bench.companion,
        TranscriptInput {
            thread_id: "t-secret".to_owned(),
            environment_id: None,
            after_sequence: None,
        },
    )
    .await
    .expect("opening");

    // Split the secret across two chunks with a tool update in between.
    bench.fake.thread_delta(
        "t-secret",
        ThreadDelta::TextDelta {
            message_id: "m1".to_owned(),
            offset: 0,
            chunk: "Use token sk-split-".to_owned(),
            done: false,
        },
    );
    bench.fake.thread_delta(
        "t-secret",
        ThreadDelta::ToolCallUpdated(ToolCallRecord {
            id: "tc-1".to_owned(),
            name: "read".to_owned(),
            title: Some("notes.md".to_owned()),
            status: ToolCallStatus::Completed,
            at_ms: 5,
        }),
    );
    bench.fake.thread_delta(
        "t-secret",
        ThreadDelta::TextDelta {
            message_id: "m1".to_owned(),
            offset: "Use token sk-split-".encode_utf16().count(),
            chunk: "secret-4242 now.".to_owned(),
            done: true,
        },
    );
    settle().await;

    let next = soon(transcript::transcript(
        &bench.companion,
        TranscriptInput {
            thread_id: "t-secret".to_owned(),
            environment_id: None,
            after_sequence: Some(opening.sequence),
        },
    ))
    .await
    .expect("incremental");

    // Tool update stays at its sequence, followed by ONE message_updated at m1's last change.
    assert_eq!(next.events.len(), 2);
    assert!(matches!(
        &next.events[0].delta,
        TranscriptDeltaVm::ToolCallUpdated { .. }
    ));
    match &next.events[1].delta {
        TranscriptDeltaVm::MessageUpdated {
            id,
            text,
            streaming,
            ..
        } => {
            assert_eq!(id, "m1");
            assert!(!streaming);
            assert_eq!(text, "Use token [REDACTED secret-like] now.");
            assert!(!text.contains(secret));
        }
        other => panic!("expected redacted MessageUpdated, got {other:?}"),
    }
}

/// Review #3: when a stream ends on its own after being unpolled and a later
/// poll with `afterSequence` starts a new stream, it must return a full
/// snapshot with `reset: true` even when the server's sequence is lower than
/// the caller's old `afterSequence`.
#[tokio::test]
async fn transcript_new_stream_after_idle_end_resets_even_with_lower_server_sequence() {
    use keeper_companion_api::TranscriptItemVm;

    let mut script = Script::connected();
    script.thread_snapshots.insert(
        "t-idle".to_owned(),
        ThreadSnapshot {
            thread_id: "t-idle".to_owned(),
            title: "Before sleep".to_owned(),
            sequence: 50,
            run_id: None,
            run_phase: RunPhase::Idle,
            last_error: None,
            pending: None,
            waiting: Vec::new(),
            items: Vec::new(),
        },
    );
    let bench = Bench::new(script);
    bench
        .companion
        .transcripts()
        .set_idle_timeout(Duration::from_millis(30));

    let opening = transcript::transcript(
        &bench.companion,
        TranscriptInput {
            thread_id: "t-idle".to_owned(),
            environment_id: None,
            after_sequence: None,
        },
    )
    .await
    .expect("opening");
    assert!(opening.sequence >= 50);

    // Wait for the stream to end by itself after being unpolled.
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Server restarts/reconnects with a lower sequence (10 < old 50) and updated snapshot.
    bench.fake.script(|s| {
        s.thread_snapshots.insert(
            "t-idle".to_owned(),
            ThreadSnapshot {
                thread_id: "t-idle".to_owned(),
                title: "After sleep".to_owned(),
                sequence: 10,
                run_id: None,
                run_phase: RunPhase::Completed,
                last_error: None,
                pending: None,
                waiting: Vec::new(),
                items: vec![ThreadItem::Message {
                    id: "m-fresh".to_owned(),
                    role: Role::Model,
                    text: "Fresh state".to_owned(),
                    streaming: false,
                    at_ms: 90,
                    inherited: false,
                    attachments: Vec::new(),
                }],
            },
        );
    });

    let resynced = soon(transcript::transcript(
        &bench.companion,
        TranscriptInput {
            thread_id: "t-idle".to_owned(),
            environment_id: None,
            after_sequence: Some(opening.sequence),
        },
    ))
    .await
    .expect("resynced snapshot");

    assert!(resynced.reset, "new stream must force reset: true");
    assert_eq!(resynced.title, "[After sleep]");
    assert!(matches!(
        resynced.items.first(),
        Some(TranscriptItemVm::Message { id, text, .. }) if id == "m-fresh" && text == "[Fresh state]"
    ));
}

/// Review #4: a change in `live` must immediately wake an already-waiting poll
/// AND immediately answer a poll that starts right after the change.
#[tokio::test]
async fn transcript_live_change_answers_waiting_poll_and_poll_started_after() {
    use keeper_ports::companion::ThreadWatchEvent;

    let mut script = Script::connected();
    script.thread_snapshots.insert(
        "t-live".to_owned(),
        ThreadSnapshot {
            thread_id: "t-live".to_owned(),
            title: "Healthy".to_owned(),
            sequence: 10,
            run_id: None,
            run_phase: RunPhase::Idle,
            last_error: None,
            pending: None,
            waiting: Vec::new(),
            items: Vec::new(),
        },
    );
    let bench = Bench::new(script);

    let mut cur = transcript::transcript(
        &bench.companion,
        TranscriptInput {
            thread_id: "t-live".to_owned(),
            environment_id: None,
            after_sequence: None,
        },
    )
    .await
    .expect("opening");
    if !cur.live {
        // Opening raced ahead of Live: the very next poll must immediately deliver live: true.
        cur = soon(transcript::transcript(
            &bench.companion,
            TranscriptInput {
                thread_id: "t-live".to_owned(),
                environment_id: None,
                after_sequence: Some(cur.sequence),
            },
        ))
        .await
        .expect("immediate live");
    }
    assert!(cur.live, "healthy stream must reach live: true right away");

    // 1. Poll ALREADY waiting when `live` flips true -> false must wake immediately.
    let companion = Arc::clone(&bench.companion);
    let after_live = cur.sequence;
    let waiting = tokio::spawn(async move {
        transcript::transcript(
            &companion,
            TranscriptInput {
                thread_id: "t-live".to_owned(),
                environment_id: None,
                after_sequence: Some(after_live),
            },
        )
        .await
    });
    settle().await;
    bench.fake.thread_event(
        "t-live",
        ThreadWatchEvent::Lost(CompanionError::Unreachable),
    );
    let lost = soon(waiting).await.expect("join").expect("lost answer");
    assert!(!lost.live);
    assert!(lost.sequence > after_live);

    // 2. `live` flips false -> true BEFORE the next poll starts: poll must return immediately.
    bench
        .fake
        .thread_event("t-live", ThreadWatchEvent::Live { sequence: 10 });
    settle().await;
    let back = soon(transcript::transcript(
        &bench.companion,
        TranscriptInput {
            thread_id: "t-live".to_owned(),
            environment_id: None,
            after_sequence: Some(lost.sequence),
        },
    ))
    .await
    .expect("immediate live after change");
    assert!(back.live);
    assert!(back.sequence > lost.sequence);
}

/// Story 5.4 (C5-REQ-10, C5-REQ-11, C5-REQ-12): `companion.workflows` redacts
/// server text and filters unsafe links, `companion.workflow_answer` answers
/// once per `answerId` and enforces `requireReason`, `companion.workflow_cancel`
/// cancels a local run, `companion.workflow_start` checks JSON object & 16 KiB
/// limit, and `companion.window` maps linked workflow targets and refusals.
#[tokio::test]
async fn workflows_redact_answer_once_cancel_start_and_linked_window() {
    use keeper_companion_api::{
        WorkflowAnswerInput, WorkflowCancelInput, WorkflowStartInput, WorkflowsInput,
    };
    use keeper_ports::companion::{
        WorkflowQuestionChoiceRecord, WorkflowQuestionLinkRecord, WorkflowQuestionRecord,
        WorkflowRunRecord, WorkflowRunStepRecord, WorkflowSummaryRecord, WorkflowsSnapshot,
    };

    let mut script = Script::connected();
    script.workflows = WorkflowsSnapshot {
        environment_id: "env-fake".to_owned(),
        workflows: vec![WorkflowSummaryRecord {
            name: "inbox-triage".to_owned(),
            version: 1,
            triggers: vec!["every 1h".to_owned()],
            asks: Vec::new(),
        }],
        runs: vec![WorkflowRunRecord {
            run_id: "wf-1".to_owned(),
            workflow: "inbox-triage".to_owned(),
            version: 1,
            title: "Triage with SECRET-VALUE".to_owned(),
            status: "waiting".to_owned(),
            detail: Some("Waiting on SECRET-VALUE".to_owned()),
            current_step: Some(WorkflowRunStepRecord {
                name: "Ask about SECRET-VALUE".to_owned(),
                kind: "ask".to_owned(),
                status: "running".to_owned(),
                started_at_ms: Some(10),
            }),
            started_at_ms: 1,
            updated_at_ms: 10,
            ..WorkflowRunRecord::default()
        }],
        questions: vec![WorkflowQuestionRecord {
            run_id: "wf-1".to_owned(),
            name: "route".to_owned(),
            kind: None,
            title: "Move SECRET-VALUE?".to_owned(),
            choices: vec![
                WorkflowQuestionChoiceRecord {
                    value: "Approve".to_owned(),
                    description: Some("Propose move".to_owned()),
                    require_reason: false,
                },
                WorkflowQuestionChoiceRecord {
                    value: "Hold".to_owned(),
                    description: Some("Need reason".to_owned()),
                    require_reason: true,
                },
            ],
            body: Some("Body with SECRET-VALUE".to_owned()),
            links: vec![
                WorkflowQuestionLinkRecord {
                    label: "Safe".to_owned(),
                    url: "https://example.test/safe".to_owned(),
                },
                WorkflowQuestionLinkRecord {
                    label: "Unsafe".to_owned(),
                    url: "javascript:alert(1)".to_owned(),
                },
            ],
            asked_at_ms: 10,
            thread_id: None,
            thread_environment_id: None,
        }],
        definition_problem: None,
        unlisted_runs: 0,
        unlisted_questions: 0,
    };
    script
        .linked_errors
        .insert("env-unpaired".to_owned(), CompanionError::LinkNotPaired);
    script
        .linked_errors
        .insert("env-asleep".to_owned(), CompanionError::PeerUnreachable);

    let bench = Bench::redacting(script, Arc::new(Planted(vec!["SECRET-VALUE".to_owned()])));

    // 1. Opening workflows snapshot passes every text through the redactor & drops unsafe links.
    let snap = soon(workflows::workflows(
        &bench.companion,
        WorkflowsInput {
            after_revision: None,
        },
    ))
    .await
    .expect("workflows snapshot");
    assert_eq!(snap.workflows.len(), 1);
    assert!(!snap.runs[0].title.contains("SECRET-VALUE"));
    assert!(snap.runs[0].title.contains("[REDACTED"));
    assert!(!snap.questions[0].title.contains("SECRET-VALUE"));
    assert_eq!(snap.questions[0].links.len(), 1);
    assert_eq!(snap.questions[0].links[0].url, "https://example.test/safe");

    // 2. Answering with `requireReason` choice without reason is refused before touching server.
    let missing_reason = workflows::answer(
        &bench.companion,
        WorkflowAnswerInput {
            run_id: "wf-1".to_owned(),
            name: "route".to_owned(),
            choice: "Hold".to_owned(),
            reason: Some("   ".to_owned()),
            answer_id: "ans-1".to_owned(),
        },
    )
    .await
    .expect_err("requires reason");
    assert!(matches!(
        missing_reason,
        Fault::Invalid {
            field: "reason",
            ..
        }
    ));

    // 3. Valid answer succeeds once; retry with same answerId does NOT hit the server a second time.
    let first = workflows::answer(
        &bench.companion,
        WorkflowAnswerInput {
            run_id: "wf-1".to_owned(),
            name: "route".to_owned(),
            choice: "Hold".to_owned(),
            reason: Some("Review later".to_owned()),
            answer_id: "ans-1".to_owned(),
        },
    )
    .await
    .expect("first answer");
    assert!(!first.already_answered);

    let cmds_after_first = bench.fake.commands().len();
    let retry = workflows::answer(
        &bench.companion,
        WorkflowAnswerInput {
            run_id: "wf-1".to_owned(),
            name: "route".to_owned(),
            choice: "Hold".to_owned(),
            reason: Some("Review later".to_owned()),
            answer_id: "ans-1".to_owned(),
        },
    )
    .await
    .expect("idempotent retry");
    assert!(retry.already_answered);
    assert_eq!(bench.fake.commands().len(), cmds_after_first);

    // 4. Start validates JSON object and 16 KiB bound, then starts idempotently.
    let non_obj = workflows::start(
        &bench.companion,
        WorkflowStartInput {
            workflow: "inbox-triage".to_owned(),
            idempotency_key: "k-bad".to_owned(),
            input_json: r#"["not-an-object"]"#.to_owned(),
        },
    )
    .await
    .expect_err("non-object refused");
    assert!(matches!(
        non_obj,
        Fault::Invalid {
            field: "inputJson",
            ..
        }
    ));

    let too_big = workflows::start(
        &bench.companion,
        WorkflowStartInput {
            workflow: "inbox-triage".to_owned(),
            idempotency_key: "k-big".to_owned(),
            input_json:
                serde_json::json!({ "blob": "x".repeat(workflows::WORKFLOW_INPUT_MAX_BYTES) })
                    .to_string(),
        },
    )
    .await
    .expect_err("oversized refused");
    assert!(matches!(
        too_big,
        Fault::Invalid {
            field: "inputJson",
            ..
        }
    ));

    // Neither a name nor a key can become an option of T3's command line.
    for (workflow, key) in [("--base-dir=/elsewhere", "k-2"), ("inbox-triage", "--json")] {
        let as_option = workflows::start(
            &bench.companion,
            WorkflowStartInput {
                workflow: workflow.to_owned(),
                idempotency_key: key.to_owned(),
                input_json: "{}".to_owned(),
            },
        )
        .await;
        assert!(matches!(as_option, Err(Fault::Invalid { .. })));
    }

    let started = workflows::start(
        &bench.companion,
        WorkflowStartInput {
            workflow: "inbox-triage".to_owned(),
            idempotency_key: "k-1".to_owned(),
            input_json: r#"{"drive":"alpha"}"#.to_owned(),
        },
    )
    .await
    .expect("started");
    assert_eq!(started.workflow, "inbox-triage");

    // 5. Cancel cancels the started run.
    let cancelled = workflows::cancel(
        &bench.companion,
        WorkflowCancelInput {
            run_id: started.run_id.clone(),
            reason: Some("Done".to_owned()),
        },
    )
    .await
    .expect("cancelled");
    assert_eq!(cancelled.run_id, started.run_id);

    // 6. Linked workflow window target surfaces LinkNotPaired and PeerUnreachable.
    let unpaired = window::window(
        &bench.companion,
        WindowInput {
            environment_id: Some("env-unpaired".to_owned()),
            workflow_run_id: Some("wf-remote".to_owned()),
            workflow_question_id: Some("q-1".to_owned()),
            ..WindowInput::default()
        },
    )
    .await
    .expect_err("unpaired");
    assert_eq!(unpaired, Fault::LinkNotPaired);

    let asleep = window::window(
        &bench.companion,
        WindowInput {
            environment_id: Some("env-asleep".to_owned()),
            workflow_run_id: Some("wf-remote".to_owned()),
            workflow_question_id: Some("q-1".to_owned()),
            ..WindowInput::default()
        },
    )
    .await
    .expect_err("asleep");
    assert_eq!(asleep, Fault::PeerUnreachable);
}

/// E02-REQ-01: `companion.window` dispatches through a single `window_open`
/// call rather than separate `window_place` + `window_session` calls, and
/// turning the switch off mid-call cancels it immediately.
#[tokio::test]
async fn companion_window_uses_single_window_open_call() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use keeper_ports::companion::{
        Archived, BoxFuture, BoxStream, CompanionServer, Cursor, Grant, Organize, Page,
        SpeechFault, SpeechRequest, SpeechStatus, ThreadWatchEvent, Transcript, WatchEvent,
        WindowCode, WindowPlace, WindowTarget, WorkflowsWatchEvent,
    };

    struct CountingOpenServer {
        inner: FakeCompanionServer,
        opens: Arc<AtomicUsize>,
    }

    impl CompanionServer for CountingOpenServer {
        fn probe(&self) -> BoxFuture<'_, Result<ServerFacts, CompanionError>> {
            self.inner.probe()
        }
        fn snapshot(&self) -> BoxFuture<'_, Result<Snapshot, CompanionError>> {
            self.inner.snapshot()
        }
        fn watch(&self, sequence: u64) -> BoxStream<'static, WatchEvent> {
            self.inner.watch(sequence)
        }
        fn archived(&self) -> BoxFuture<'_, Result<Archived, CompanionError>> {
            self.inner.archived()
        }
        fn older_settled(
            &self,
            cursor: Option<Cursor>,
            limit: u32,
        ) -> BoxFuture<'_, Result<Page, CompanionError>> {
            self.inner.older_settled(cursor, limit)
        }
        fn transcript(
            &self,
            thread_id: &str,
            cursor: Option<Cursor>,
        ) -> BoxFuture<'_, Result<Transcript, CompanionError>> {
            self.inner.transcript(thread_id, cursor)
        }
        fn organize(
            &self,
            thread_id: &str,
            change: Organize,
        ) -> BoxFuture<'_, Result<(), CompanionError>> {
            self.inner.organize(thread_id, change)
        }
        fn watch_thread(&self, thread_id: &str) -> BoxStream<'static, ThreadWatchEvent> {
            self.inner.watch_thread(thread_id)
        }
        fn send_message(
            &self,
            thread_id: &str,
            command_id: &str,
            message_id: &str,
            text: &str,
        ) -> BoxFuture<'_, Result<u64, CompanionError>> {
            self.inner
                .send_message(thread_id, command_id, message_id, text)
        }
        fn stop_thread(
            &self,
            thread_id: &str,
            command_id: &str,
        ) -> BoxFuture<'_, Result<u64, CompanionError>> {
            self.inner.stop_thread(thread_id, command_id)
        }
        fn watch_workflows(&self) -> BoxStream<'static, WorkflowsWatchEvent> {
            self.inner.watch_workflows()
        }
        fn answer_workflow_question(
            &self,
            run_id: &str,
            name: &str,
            choice: &str,
            reason: Option<&str>,
        ) -> BoxFuture<'_, Result<(), CompanionError>> {
            self.inner
                .answer_workflow_question(run_id, name, choice, reason)
        }
        fn cancel_workflow_run(
            &self,
            run_id: &str,
            reason: Option<&str>,
        ) -> BoxFuture<'_, Result<(), CompanionError>> {
            self.inner.cancel_workflow_run(run_id, reason)
        }
        fn start_workflow(
            &self,
            workflow: &str,
            idempotency_key: &str,
            input_json: &str,
        ) -> BoxFuture<'_, Result<String, CompanionError>> {
            self.inner
                .start_workflow(workflow, idempotency_key, input_json)
        }
        fn issue(&self) -> BoxFuture<'_, Result<Grant, CompanionError>> {
            self.inner.issue()
        }
        fn check(&self) -> BoxFuture<'_, Result<GrantState, CompanionError>> {
            self.inner.check()
        }
        fn revoke(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
            self.inner.revoke()
        }
        fn window_place(
            &self,
            _target: WindowTarget,
        ) -> BoxFuture<'_, Result<WindowPlace, CompanionError>> {
            panic!("companion.window must call window_open instead of window_place");
        }
        fn window_session(&self) -> BoxFuture<'_, Result<WindowSession, CompanionError>> {
            panic!("companion.window must call window_open instead of window_session");
        }
        fn window_open(
            &self,
            target: WindowTarget,
        ) -> BoxFuture<'_, Result<(WindowPlace, WindowSession), CompanionError>> {
            self.opens.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let place = self.inner.window_place(target).await?;
                let session = self.inner.window_session().await?;
                Ok((place, session))
            })
        }
        fn window_code(&self) -> BoxFuture<'_, Result<WindowCode, CompanionError>> {
            self.inner.window_code()
        }
        fn window_revoke(&self) -> BoxFuture<'_, Result<(), CompanionError>> {
            self.inner.window_revoke()
        }
        fn speech_status(&self) -> BoxFuture<'_, Result<SpeechStatus, SpeechFault>> {
            self.inner.speech_status()
        }
        fn transcribe_local(
            &self,
            request: SpeechRequest,
        ) -> BoxFuture<'_, Result<String, SpeechFault>> {
            self.inner.transcribe_local(request)
        }
    }

    let opens = Arc::new(AtomicUsize::new(0));
    let opens_ref = Arc::clone(&opens);
    let bench = Bench::over(Script::connected(), move |fake| {
        Some(Arc::new(CountingOpenServer {
            inner: fake.clone(),
            opens: Arc::clone(&opens_ref),
        }))
    });

    for input in [
        WindowInput::default(),
        WindowInput {
            thread_id: Some("t-1".to_owned()),
            ..WindowInput::default()
        },
        WindowInput {
            prompt: Some("draft".to_owned()),
            ..WindowInput::default()
        },
        WindowInput {
            thread_id: Some("t-remote".to_owned()),
            environment_id: Some("env-peer".to_owned()),
            ..WindowInput::default()
        },
    ] {
        let before = opens.load(Ordering::SeqCst);
        let vm = window::window(&bench.companion, input)
            .await
            .expect("opened");
        assert!(vm.fresh);
        assert_eq!(opens.load(Ordering::SeqCst), before + 1);
    }

    // Switching off while `window_open` is in flight cancels immediately (CO/AD-2).
    let hold = bench.fake.hold("window_place");
    let companion = Arc::clone(&bench.companion);
    let asked =
        tokio::spawn(async move { window::window(&companion, WindowInput::default()).await });
    soon(bench.fake.called("window_place", 5)).await;
    bench.switch.turn(false);
    assert_eq!(
        soon(asked).await.expect("join"),
        Err(Fault::Unavailable(CompanionReason::Off))
    );
    drop(hold);
}

/// Whoever comes as one read of the switch ends begins the next one or joins
/// it: with no read to join, the place for one is free.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_of_the_switch_ends_with_its_place_free() {
    let bench = Bench::new(Script::connected());
    let companion = Arc::clone(&bench.companion);
    let over = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watching = std::thread::spawn({
        let (companion, over) = (Arc::clone(&companion), Arc::clone(&over));
        move || {
            let mut taken = 0_u32;
            while !over.load(std::sync::atomic::Ordering::SeqCst) {
                let slot = &companion.switch_probe;
                let reading = crate::lock(&slot.state);
                if reading.is_none() && slot.permit.available_permits() == 0 {
                    taken += 1;
                }
            }
            taken
        }
    });
    for _ in 0..2_000 {
        let read = companion.probe_switch_once(None, crate::Fault::Busy).await;
        assert!(matches!(read, Ok((true, _, _))));
    }
    over.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(watching.join().expect("joined"), 0);
}
