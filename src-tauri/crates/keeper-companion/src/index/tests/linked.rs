//! The conversations of linked machines (AA/AD-11, A2-REQ-05..07), over a
//! scripted server and a clock that stands still until somebody waits for it.

use keeper_companion_api::{
    CompanionReason, MachineState, OtherMachinesAccess, OtherMachinesInput, SaveInput, SendInput,
    StopInput,
};
use keeper_ports::companion::{History as _, LinkState, ListAccess, Written};
use keeper_testkit::companion::FakeMachine;

use super::*;
use crate::index::linked::{
    AGAIN, ASK_AGAIN, AT_ONCE, LINKS_EVERY, LIVE_SEEN, LIVE_UNSEEN, WHOLE_EVERY,
};
use crate::{connect, history, machines, send};

const ON: OtherMachinesInput = OtherMachinesInput { on: true };
const OFF: OtherMachinesInput = OtherMachinesInput { on: false };

/// One in which something goes on.
fn working(id: &str, updated_at_ms: u64) -> ThreadRecord {
    ThreadRecord {
        active: true,
        status: "running".to_owned(),
        ..row(id, updated_at_ms)
    }
}

fn waiting(id: &str, updated_at_ms: u64) -> ThreadRecord {
    ThreadRecord {
        pending: Some(Pending::Unsaid),
        ..working(id, updated_at_ms)
    }
}

/// This device's `threads`, and the machines by their id: each is called as its
/// id, and has the one project.
fn world(threads: Vec<ThreadRecord>, machines: Vec<(&str, Vec<ThreadRecord>)>) -> Bench {
    let machine = |(id, threads): (&str, Vec<ThreadRecord>)| {
        let machine = FakeMachine {
            projects: vec![project()],
            ..FakeMachine::answering(id, threads)
        };
        (id.to_owned(), machine)
    };
    Bench::new(Script {
        machines: machines.into_iter().map(machine).collect(),
        ..script(threads)
    })
}

/// [`world`] followed, with the list switched on by the person.
async fn shown(
    threads: Vec<ThreadRecord>,
    machines: Vec<(&str, Vec<ThreadRecord>)>,
) -> (Bench, Running) {
    let bench = world(threads, machines);
    let running = following(&bench).await;
    machines::other_machines(&bench.companion, ON)
        .await
        .expect("on");
    (bench, running)
}

/// A page of the active shelf with the other machines' rows.
async fn all(companion: &Companion) -> ThreadsPageVm {
    some(companion, None, 200).await
}

async fn some(companion: &Companion, cursor: Option<&str>, limit: u32) -> ThreadsPageVm {
    let input = ThreadsInput {
        shelf: Shelf::Active,
        cursor: cursor.map(str::to_owned),
        limit: Some(limit),
        machines: Some(true),
    };
    index::threads(companion, input).await.expect("a page")
}

/// The page once `what` holds of it, however long it takes by the clock.
async fn once(companion: &Companion, what: impl Fn(&ThreadsPageVm) -> bool) -> ThreadsPageVm {
    let looked = async {
        loop {
            let page = all(companion).await;
            if what(&page) {
                return page;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(3_600), looked)
        .await
        .expect("within the hour")
}

/// Every row by its machine and id.
fn named(page: &ThreadsPageVm) -> Vec<(&str, &str)> {
    let of = |row: &ThreadRowVm| {
        if row.machine.here {
            assert_eq!(row.machine.environment_id, ENVIRONMENT);
        }
    };
    page.rows.iter().for_each(of);
    page.rows
        .iter()
        .map(|row| match row.machine.here {
            true => ("here", row.id.as_str()),
            false => (row.machine.environment_id.as_str(), row.id.as_str()),
        })
        .collect()
}

fn state_of(page: &ThreadsPageVm, id: &str) -> MachineState {
    let machine = page.machines.iter().find(|one| one.environment_id == id);
    machine.expect(id).state
}

fn change(bench: &Bench, id: &'static str, change: impl FnOnce(&mut FakeMachine)) {
    bench
        .fake
        .script(|script| change(script.machines.get_mut(id).expect(id)));
}

/// How often a machine was asked, for what goes on and for its whole list.
fn asked_of(bench: &Bench, id: &str) -> (usize, usize) {
    let calls = bench.fake.linked_calls();
    let count = |live: bool| {
        let of = Some((id.to_owned(), live));
        calls.iter().filter(|(_, one)| *one == of).count()
    };
    (count(true), count(false))
}

/// It is off until the person switches it on: no machine is asked for anything,
/// and the page says that some are left out. Who asks for no machines is told of
/// none.
#[tokio::test(start_paused = true)]
async fn the_other_machines_are_left_out_until_the_person_says_so() {
    let bench = world(vec![row("t1", 1)], vec![("birch", vec![row("b1", 2)])]);
    let running = following(&bench).await;
    let page = once(&bench.companion, |page| page.others.sentence.is_some()).await;
    assert_eq!(page.others.access, OtherMachinesAccess::Off);
    assert_eq!(
        page.others.sentence.as_deref(),
        Some("The conversations of 1 other machine are left out.")
    );
    assert_eq!(named(&page), [("here", "t1")]);
    assert!(page.machines.is_empty());
    tokio::time::sleep(Duration::from_secs(1_800)).await;
    let calls = bench.fake.linked_calls();
    assert!(
        calls
            .iter()
            .all(|(call, _)| ["list_access", "other_machines"].contains(call)),
        "{calls:?}"
    );
    assert!(!bench.fake.commands().contains(&Command::IssueList));
    bench.companion.stop(running).await;
}

/// A2-REQ-05: switched on, each machine's rows stand among this device's, with its
/// name, in the shelf's one order; the texts have passed the redactor, and nothing
/// of this device's is said of them. The other shelves stay this device's.
#[tokio::test(start_paused = true)]
async fn the_rows_of_each_machine_stand_among_this_devices() {
    let (bench, running) = shown(
        vec![row("t1", 30), working("t2", 1), settled("t9", 5)],
        vec![
            ("birch", vec![waiting("b1", 1), row("b2", 40)]),
            ("cedar", vec![row("c1", 20), settled("c9", 50)]),
        ],
    )
    .await;
    // This device keeps one of the same id as a row of birch's.
    let kept = Written {
        drive: "harbor/harbor".to_owned(),
        session: "60-sessions/active/s".to_owned(),
        file: "conversations/c.md".to_owned(),
        part: 1,
        sha256: String::new(),
        through: String::new(),
        yes_ms: 0,
    };
    let written = bench.history.put_written(ENVIRONMENT, "b2", &kept);
    written.expect("kept");
    let page = once(&bench.companion, |page| page.rows.len() == 5).await;
    assert_eq!(
        named(&page),
        [
            ("birch", "b1"),
            ("here", "t2"),
            ("birch", "b2"),
            ("here", "t1"),
            ("cedar", "c1"),
        ]
    );
    let first = &page.rows[0];
    assert_eq!(first.machine.label, "[birch]");
    assert_eq!(first.machine.old_ms, None);
    assert_eq!(first.title, "[title b1]");
    assert_eq!(first.project.key, "birch/p1");
    assert_eq!(first.project.title, "[Demo]");
    assert_eq!(first.state, ThreadState::NeedsYou);
    assert_eq!(first.needs, None, "the machine does not say for what");
    assert!(page.rows.iter().all(|row| row.saved.is_none()));
    assert_eq!((page.counts.active, page.counts.settled), (5, 1));
    let machines: Vec<(&str, MachineState, bool)> = page
        .machines
        .iter()
        .map(|one| (one.label.as_str(), one.state, one.sentence.is_none()))
        .collect();
    assert_eq!(
        machines,
        [
            ("[birch]", MachineState::Answers, true),
            ("[cedar]", MachineState::Answers, true),
        ]
    );
    assert_eq!(page.others.access, OtherMachinesAccess::On);
    assert_eq!(page.others.sentence, None);

    // Who does not ask for them gets this device's alone, and its counts.
    let plain = super::page(&bench.companion, Shelf::Active, None).await;
    assert_eq!(ids(&plain), ["t2", "t1"]);
    assert_eq!(plain.counts.active, 2);
    assert!(plain.machines.is_empty());
    let settled = ThreadsInput {
        machines: Some(true),
        ..shelf(Shelf::Settled)
    };
    let settled = index::threads(&bench.companion, settled)
        .await
        .expect("a page");
    assert_eq!(ids(&settled), ["t9"]);

    // keeper's own notices are of this device's conversations.
    assert!(needs_after(&bench.companion, None).await.needs.is_empty());
    bench.companion.stop(running).await;
}

/// Two machines may hold the same id: both are listed, and pages go through all
/// rows without skipping or repeating one.
#[tokio::test(start_paused = true)]
async fn the_same_id_on_two_machines_is_two_conversations() {
    let same = || vec![row("x", 7), row("y", 7)];
    let (bench, running) = shown(same(), vec![("birch", same()), ("cedar.v2", same())]).await;
    let whole = once(&bench.companion, |page| page.rows.len() == 6).await;
    let expected = named(&whole);
    assert_eq!(expected.iter().filter(|(_, id)| *id == "x").count(), 3);
    for limit in [1, 2, 4] {
        let mut seen = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let page = some(&bench.companion, cursor.as_deref(), limit).await;
            let rows = named(&page).into_iter();
            seen.extend(rows.map(|(of, id)| (of.to_owned(), id.to_owned())));
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        let seen: Vec<(&str, &str)> = seen
            .iter()
            .map(|(of, id)| (of.as_str(), id.as_str()))
            .collect();
        assert_eq!(seen, expected, "{limit} at a time");
    }
    bench.companion.stop(running).await;
}

/// A2-REQ-06: a machine that does not answer keeps its rows, with the time they
/// are from; it answers again and they are how things are. Meanwhile neither
/// another machine nor this device waits for it.
#[tokio::test(start_paused = true)]
async fn a_silent_machine_keeps_its_rows_and_delays_nobody() {
    let (bench, running) = shown(
        vec![row("t1", 1)],
        vec![
            ("birch", vec![waiting("b1", 1)]),
            ("cedar", vec![working("c1", 2)]),
        ],
    )
    .await;
    once(&bench.companion, |page| page.rows.len() == 3).await;
    // birch takes the question and says nothing.
    let held = bench.fake.hold("linked_threads:birch");
    bench.clock.set(2_000);
    let (_, before) = asked_of(&bench, "birch");
    change(&bench, "cedar", |machine| {
        machine.threads = vec![working("c1", 2), working("c2", 3)];
    });
    bench.fake.send(Change::Row(Box::new(row("t2", 9))));
    let page = once(&bench.companion, |page| page.rows.len() == 5).await;
    assert!(named(&page).contains(&("cedar", "c2")));
    assert!(named(&page).contains(&("here", "t2")));
    assert_eq!(state_of(&page, "birch"), MachineState::Answers);
    // Not one more question goes to it while it has one.
    tokio::time::sleep(Duration::from_secs(900)).await;
    let (live, whole) = asked_of(&bench, "birch");
    assert!(live + whole <= before + 2, "{live} {whole}");

    change(&bench, "birch", |machine| {
        machine.state = LinkState::Silent;
        machine.error = Some(CompanionError::PeerUnreachable);
    });
    held.release();
    let page = once(&bench.companion, |page| {
        state_of(page, "birch") == MachineState::Silent
    })
    .await;
    let old = &page.rows[0];
    assert_eq!(old.machine.environment_id, "birch");
    assert_eq!(old.state, ThreadState::NeedsYou);
    assert_eq!(old.machine.old_ms, Some(1_000), "when it last gave them");
    let birch = &page.machines[0];
    assert_eq!(birch.heard_at_ms, Some(1_000));
    assert_eq!(birch.sentence.as_deref(), Some("[birch] does not answer."));
    let cedar = page.rows.iter().find(|row| row.id == "c1").expect("c1");
    assert_eq!(cedar.machine.old_ms, None);

    // Its link says so first, and its whole list is read at once.
    bench.clock.set(3_000);
    change(&bench, "birch", |machine| {
        machine.state = LinkState::Answers;
        machine.error = None;
        machine.threads = vec![row("b2", 3)];
    });
    let page = once(&bench.companion, |page| {
        state_of(page, "birch") == MachineState::Answers && named(page).contains(&("birch", "b2"))
    })
    .await;
    assert!(!named(&page).contains(&("birch", "b1")));
    assert!(page.rows.iter().all(|row| row.machine.old_ms.is_none()));
    bench.companion.stop(running).await;
}

/// Each way a machine gives no list is its own state with its own sentence, and
/// its rows stay. One whose link ran out, or that refuses it, is not asked again
/// and again; a new link is.
#[tokio::test(start_paused = true)]
async fn each_way_a_machine_gives_no_list_is_told_apart() {
    for (error, link, state, says) in [
        (
            CompanionError::PeerUnreachable,
            LinkState::Silent,
            MachineState::Silent,
            "does not answer",
        ),
        (
            CompanionError::LinkExpired,
            LinkState::Expired,
            MachineState::Expired,
            "has expired",
        ),
        // T3's own list of links calls these two reachable.
        (
            CompanionError::LinkRefused,
            LinkState::Answers,
            MachineState::Refused,
            "does not accept the link",
        ),
        (
            CompanionError::LinkTooOld,
            LinkState::Answers,
            MachineState::TooOld,
            "gave no list",
        ),
    ] {
        let (bench, running) = shown(vec![], vec![("birch", vec![working("b1", 1)])]).await;
        once(&bench.companion, |page| page.rows.len() == 1).await;
        change(&bench, "birch", |machine| {
            machine.state = link;
            machine.error = Some(error.clone());
        });
        let page = once(&bench.companion, |page| state_of(page, "birch") == state).await;
        let sentence = page.machines[0].sentence.as_deref().expect("a sentence");
        assert!(sentence.contains(says), "{state:?}: {sentence}");
        assert_eq!(page.rows[0].machine.old_ms, Some(1_000), "{state:?}");

        let before = asked_of(&bench, "birch");
        let revision = bench.companion.notices().revision();
        tokio::time::sleep(AGAIN * 6).await;
        let after = asked_of(&bench, "birch");
        let more = after.0 + after.1 - before.0 - before.1;
        let most = if state == MachineState::Expired { 0 } else { 6 };
        assert!(
            more <= most,
            "{state:?}: asked {more} times in half an hour"
        );
        assert_eq!(
            bench.companion.notices().revision(),
            revision,
            "{state:?}: nothing new, so no page is woken"
        );

        change(&bench, "birch", |machine| {
            machine.state = LinkState::Answers;
            machine.expires_at_ms = machine.expires_at_ms.map(|at| at + 1);
            machine.error = None;
        });
        let asked = tokio::time::Instant::now();
        once(&bench.companion, |page| {
            state_of(page, "birch") == MachineState::Answers
        })
        .await;
        assert!(asked.elapsed() <= LINKS_EVERY * 2, "{state:?}");
        bench.companion.stop(running).await;
    }
}

/// What goes on is read each 20 seconds while a window waits for it, each minute
/// else; the whole list each 5 minutes; and nothing in between.
#[tokio::test(start_paused = true)]
async fn a_machine_is_asked_gently() {
    let (bench, running) = shown(vec![], vec![("birch", vec![working("b1", 1)])]).await;
    let first = once(&bench.companion, |page| page.rows.len() == 1).await;
    assert_eq!(asked_of(&bench, "birch"), (0, 1), "its whole list first");
    let half_an_hour = Duration::from_secs(1_800);
    let times = |every: Duration| (half_an_hour.as_secs() / every.as_secs()) as usize;

    tokio::time::sleep(half_an_hour).await;
    let (live, whole) = asked_of(&bench, "birch");
    assert!(live <= times(LIVE_UNSEEN) && live >= 20, "{live}");
    assert!(whole <= 1 + times(WHOLE_EVERY) && whole >= 5, "{whole}");

    // A window waits: one long poll after another, a moment between them.
    let waits = async {
        let mut revision = first.revision;
        loop {
            let input = NextInput {
                revision,
                shelf: Shelf::Active,
                limit: None,
                machines: Some(true),
            };
            let page = index::next(&bench.companion, input).await.expect("a page");
            revision = page.revision;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    };
    let _ = tokio::time::timeout(half_an_hour, waits).await;
    let seen = asked_of(&bench, "birch").0 - live;
    assert!(seen <= times(LIVE_SEEN) + 1, "{seen}");
    assert!(seen > times(LIVE_UNSEEN) * 2, "{seen}");
    bench.companion.stop(running).await;
}

/// Machines are asked side by side, four at a time, and one that never answers
/// takes one place of those.
#[tokio::test(start_paused = true)]
async fn no_more_than_four_machines_are_asked_at_once() {
    let names = ["m1", "m2", "m3", "m4", "m5", "m6", "m7"];
    let machines = names.map(|name| (name, vec![row(name, 1)]));
    let bench = world(vec![], machines.to_vec());
    let running = following(&bench).await;
    let held = bench.fake.hold("linked_threads");
    machines::other_machines(&bench.companion, ON)
        .await
        .expect("on");
    tokio::time::sleep(Duration::from_secs(5)).await;
    let asked = |bench: &Bench| {
        let calls = bench.fake.linked_calls().into_iter();
        calls.filter(|(call, _)| *call == "linked_threads").count()
    };
    assert_eq!(asked(&bench), AT_ONCE);
    held.release();
    once(&bench.companion, |page| page.rows.len() == names.len()).await;
    bench.companion.stop(running).await;
}

/// A row that a whole list lacks is gone; one that a cut list lacks stays, and so
/// does one that only stopped going on, whose end the whole list tells at once.
#[tokio::test(start_paused = true)]
async fn a_row_leaves_only_when_a_whole_list_lacks_it() {
    let (bench, running) = shown(
        vec![],
        vec![("birch", vec![working("b1", 5), row("b2", 4), row("b3", 3)])],
    )
    .await;
    let page = once(&bench.companion, |page| page.rows.len() == 3).await;
    assert!(page.machines[0].complete);
    let (_, whole) = asked_of(&bench, "birch");

    // b1 ends: what goes on lacks it, and the whole list is read for it.
    change(&bench, "birch", |machine| {
        machine.threads = vec![row("b1", 6), row("b2", 4)];
    });
    let page = once(&bench.companion, |page| page.rows.len() == 2).await;
    assert_eq!(named(&page), [("birch", "b1"), ("birch", "b2")]);
    assert_eq!(page.rows[0].state, ThreadState::Idle);
    assert_eq!(asked_of(&bench, "birch").1, whole + 1);

    // Cut: what it names is taken, and what it does not name stays.
    change(&bench, "birch", |machine| {
        machine.complete = false;
        machine.threads = vec![row("b4", 9)];
    });
    let page = once(&bench.companion, |page| page.rows.len() == 3).await;
    assert!(!page.machines[0].complete);
    assert_eq!(
        named(&page),
        [("birch", "b4"), ("birch", "b1"), ("birch", "b2")]
    );
    bench.companion.stop(running).await;
}

/// A subagent has no row: it is counted on the conversation it works for, which
/// needs the person when it does, through another subagent too.
#[tokio::test(start_paused = true)]
async fn a_waiting_subagent_counts_for_its_conversation() {
    let child = |id: &str, of: &str, waits: bool| ThreadRecord {
        subagent_of: Some(of.to_owned()),
        pending: waits.then_some(Pending::Unsaid),
        ..working(id, 1)
    };
    let (bench, running) = shown(
        vec![],
        vec![(
            "birch",
            vec![
                working("b1", 2),
                child("s1", "b1", false),
                child("s2", "s1", true),
                working("b2", 1),
                child("s3", "b2", false),
                child("round", "round", true),
            ],
        )],
    )
    .await;
    let page = once(&bench.companion, |page| {
        page.rows.len() == 2 && page.rows[0].subagents > 0
    })
    .await;
    assert_eq!(named(&page), [("birch", "b1"), ("birch", "b2")]);
    assert_eq!(page.rows[0].state, ThreadState::NeedsYou);
    assert_eq!((page.rows[0].subagents, page.rows[1].subagents), (2, 1));
    assert_eq!(page.rows[1].state, ThreadState::Working);
    bench.companion.stop(running).await;
}

/// A2-REQ-07: nothing is changed on another machine. Each act that names one is
/// refused before the server hears of it, though it has a conversation of that id;
/// one that names this device goes on.
#[tokio::test(start_paused = true)]
async fn no_act_reaches_another_machines_conversation() {
    let (bench, running) = shown(
        vec![row("x", 1), row("y", 1)],
        vec![("birch", vec![row("x", 1)])],
    )
    .await;
    once(&bench.companion, |page| page.rows.len() == 3).await;
    let companion = &bench.companion;
    let before = (bench.fake.commands(), bench.fake.calls());
    for environment_id in ["birch", "nobody", ""] {
        let named = || Some(environment_id.to_owned());
        for change in [
            OrganizeChange::Settle,
            OrganizeChange::Unsettle,
            OrganizeChange::Archive,
            OrganizeChange::Unarchive,
            OrganizeChange::Pin,
            OrganizeChange::Unpin,
            OrganizeChange::Unsnooze,
        ] {
            let input = OrganizeInput {
                environment_id: named(),
                ..input(change, None)
            };
            let input = OrganizeInput {
                thread_id: "x".to_owned(),
                ..input
            };
            let refused = organize::organize(companion, input).await;
            assert_eq!(refused, Err(Fault::OtherMachine), "{change:?}");
        }
        let save = SaveInput {
            thread_id: "x".to_owned(),
            environment_id: named(),
        };
        assert_eq!(
            history::save(companion, save).await,
            Err(Fault::OtherMachine)
        );
        let text = SendInput {
            thread_id: "x".to_owned(),
            environment_id: named(),
            text: "hello".to_owned(),
            command_id: "c1".to_owned(),
            message_id: None,
        };
        assert_eq!(send::send(companion, text).await, Err(Fault::OtherMachine));
        let stop = StopInput {
            thread_id: "x".to_owned(),
            environment_id: named(),
            command_id: None,
        };
        assert_eq!(send::stop(companion, stop).await, Err(Fault::OtherMachine));
    }
    assert_eq!((bench.fake.commands(), bench.fake.calls()), before);
    let error = crate::module::op_error(Fault::OtherMachine);
    assert_eq!(error.reason, keeper_companion_api::OTHER_MACHINE);

    let here = OrganizeInput {
        thread_id: "x".to_owned(),
        environment_id: Some(ENVIRONMENT.to_owned()),
        change: OrganizeChange::Pin,
        snoozed_until_ms: None,
    };
    organize::organize(companion, here).await.expect("pinned");
    let page = all(companion).await;
    let pinned: Vec<(&str, bool)> = page
        .rows
        .iter()
        .filter(|row| row.pinned)
        .map(|row| (row.id.as_str(), row.machine.here))
        .collect();
    assert_eq!(pinned, [("x", true)]);
    bench.companion.stop(running).await;
}

/// The switch off gives the credential back and forgets every row at once; so do
/// disconnecting, which gives both back, and the companion's own switch, which
/// asks nothing any more.
#[tokio::test(start_paused = true)]
async fn switched_off_nothing_of_the_machines_is_left() {
    let (bench, running) = shown(vec![row("t1", 1)], vec![("birch", vec![row("b1", 1)])]).await;
    let companion = &bench.companion;
    once(companion, |page| page.rows.len() == 2).await;
    assert_eq!(bench.fake.commands(), [Command::IssueList]);
    let said = machines::other_machines(companion, OFF).await.expect("off");
    assert_eq!(said.access, OtherMachinesAccess::Off);
    assert_eq!(
        bench.fake.commands(),
        [Command::IssueList, Command::RevokeList]
    );
    let page = all(companion).await;
    assert_eq!(named(&page), [("here", "t1")]);
    assert!(page.machines.is_empty());
    let asked = asked_of(&bench, "birch");
    tokio::time::sleep(Duration::from_secs(1_800)).await;
    assert_eq!(asked_of(&bench, "birch"), asked, "and it is asked no more");

    machines::other_machines(companion, ON).await.expect("on");
    once(companion, |page| page.rows.len() == 2).await;
    connect::disconnect(companion).await.expect("disconnected");
    let gave: Vec<Command> = bench.fake.commands().split_off(3);
    assert_eq!(
        gave,
        [Command::WindowRevoke, Command::RevokeList, Command::Revoke]
    );
    assert_eq!(named(&all(companion).await), [("here", "t1")]);

    connect::connect(companion).await.expect("connected");
    tokio::time::sleep(LINKS_EVERY * 2).await;
    let page = all(companion).await;
    assert_eq!(page.others.access, OtherMachinesAccess::Off, "still off");
    machines::other_machines(companion, ON).await.expect("on");
    once(companion, |page| page.rows.len() == 2).await;
    bench.switch.turn(false);
    companion.stop(running).await;
    let calls = bench.fake.linked_calls().len();
    tokio::time::sleep(Duration::from_secs(1_800)).await;
    assert_eq!(bench.fake.linked_calls().len(), calls);
    assert!(!companion.index().linked().forget(), "nothing was left");
}

/// Taken back in the companion, it is said once, its rows are gone, and none is
/// taken again by keeper itself.
#[tokio::test(start_paused = true)]
async fn access_taken_back_in_the_companion_ends_the_list() {
    let (bench, running) = shown(vec![row("t1", 1)], vec![("birch", vec![row("b1", 1)])]).await;
    once(&bench.companion, |page| page.rows.len() == 2).await;
    bench
        .fake
        .script(|script| script.list = ListAccess::Revoked);
    let from = tokio::time::Instant::now();
    let page = once(&bench.companion, |page| {
        page.others.access == OtherMachinesAccess::TakenBack
    })
    .await;
    assert!(from.elapsed() <= LINKS_EVERY * 2);
    assert_eq!(named(&page), [("here", "t1")]);
    let sentence = page.others.sentence.expect("a sentence");
    assert!(sentence.contains("back in T3 Code"), "{sentence}");
    let asked = asked_of(&bench, "birch");
    tokio::time::sleep(Duration::from_secs(1_800)).await;
    assert_eq!(asked_of(&bench, "birch"), asked);
    assert_eq!(bench.fake.commands(), [Command::IssueList]);
    bench.companion.stop(running).await;
}

/// T3 answers in a way keeper does not read: this device alone is shown, and the
/// page says why; it is read again later. A T3 that is only away changes nothing.
#[tokio::test(start_paused = true)]
async fn an_answer_nobody_can_read_leaves_this_device_alone() {
    let (bench, running) = shown(vec![row("t1", 1)], vec![("birch", vec![row("b1", 1)])]).await;
    once(&bench.companion, |page| page.rows.len() == 2).await;
    bench
        .fake
        .script(|script| script.links_error = Some(CompanionError::Unreachable));
    tokio::time::sleep(LINKS_EVERY * 5).await;
    assert_eq!(all(&bench.companion).await.rows.len(), 2);
    bench
        .fake
        .script(|script| script.links_error = Some(CompanionError::Protocol));
    let page = once(&bench.companion, |page| page.rows.len() == 1).await;
    assert_eq!(page.others.access, OtherMachinesAccess::On);
    assert!(page.others.sentence.is_some());
    bench.fake.script(|script| script.links_error = None);
    let page = once(&bench.companion, |page| page.rows.len() == 2).await;
    assert_eq!(page.others.sentence, None);
    bench.companion.stop(running).await;
}

/// A machine that is linked no more is gone with its rows; another takes no part
/// in it. More than keeper lists are not listed.
#[tokio::test(start_paused = true)]
async fn a_machine_linked_no_more_is_gone() {
    let (bench, running) = shown(
        vec![],
        vec![("birch", vec![row("b1", 1)]), ("cedar", vec![row("c1", 1)])],
    )
    .await;
    once(&bench.companion, |page| page.rows.len() == 2).await;
    bench.fake.script(|script| {
        script.machines.remove("birch");
        script.machines.get_mut("cedar").expect("cedar").label = "Cedar".to_owned();
    });
    let page = once(&bench.companion, |page| page.rows.len() == 1).await;
    assert_eq!(page.machines.len(), 1);
    assert_eq!(page.machines[0].label, "[Cedar]");
    let asked = asked_of(&bench, "birch");
    tokio::time::sleep(Duration::from_secs(900)).await;
    assert_eq!(asked_of(&bench, "birch"), asked);
    bench.fake.script(|script| {
        for n in 0..30 {
            let machine = FakeMachine::answering("m", vec![row("m", 1)]);
            script.machines.insert(format!("m{n:02}"), machine);
        }
    });
    let page = once(&bench.companion, |page| page.machines.len() > 1).await;
    assert_eq!(page.machines.len(), index::linked::MACHINES_MAX);
    bench.companion.stop(running).await;
}

/// A list that runs into keeper's own limit is a machine that does not answer,
/// though its link does: the page says so and from when its rows are, does not
/// waver, and asks ever more rarely. A list that comes makes it well again.
#[tokio::test(start_paused = true)]
async fn a_machine_whose_list_never_ends_is_a_silent_one() {
    let (bench, running) = shown(vec![row("t1", 1)], vec![("birch", vec![waiting("b1", 1)])]).await;
    once(&bench.companion, |page| page.rows.len() == 2).await;
    change(&bench, "birch", |machine| {
        machine.error = Some(CompanionError::Unreachable);
    });
    let page = once(&bench.companion, |page| {
        state_of(page, "birch") == MachineState::Silent
    })
    .await;
    let old = page.rows.iter().find(|row| row.id == "b1").expect("b1");
    assert_eq!(old.machine.old_ms, Some(1_000));
    let sentence = page.machines[0].sentence.as_deref();
    assert_eq!(sentence, Some("[birch] does not answer."));

    let before = asked_of(&bench, "birch");
    let revision = bench.companion.notices().revision();
    let two_hours = Duration::from_secs(7_200);
    tokio::time::sleep(two_hours).await;
    let after = asked_of(&bench, "birch");
    assert_eq!(bench.companion.notices().revision(), revision);
    let more = after.0 + after.1 - before.0 - before.1;
    let most = two_hours.as_secs() / AGAIN.as_secs() + 6;
    assert!((20..=most as usize).contains(&more), "{more}");

    change(&bench, "birch", |machine| machine.error = None);
    let page = once(&bench.companion, |page| {
        state_of(page, "birch") == MachineState::Answers
    })
    .await;
    assert!(page.rows.iter().all(|row| row.machine.old_ms.is_none()));
    bench.companion.stop(running).await;
}

/// This device's own companion is away: that says nothing of another machine.
#[tokio::test(start_paused = true)]
async fn a_companion_that_is_away_makes_no_machine_silent() {
    let (bench, running) = shown(vec![], vec![("birch", vec![row("b1", 1)])]).await;
    once(&bench.companion, |page| page.rows.len() == 1).await;
    change(&bench, "birch", |machine| {
        machine.error = Some(CompanionError::NotRunning);
    });
    tokio::time::sleep(AGAIN * 2).await;
    let page = all(&bench.companion).await;
    assert_eq!(state_of(&page, "birch"), MachineState::Answers);
    // Nobody confirmed its rows meanwhile, and they are told with their age.
    bench.clock.set(1_000 + 6 * 60_000);
    let page = all(&bench.companion).await;
    assert_eq!(page.rows[0].machine.old_ms, Some(1_000));
    bench.companion.stop(running).await;
}

/// One call that was refused is no advice to update a machine; a second is.
#[tokio::test(start_paused = true)]
async fn one_list_that_was_refused_asks_nobody_to_update() {
    for error in [CompanionError::LinkTooOld, CompanionError::Protocol] {
        let (bench, running) = shown(vec![], vec![("birch", vec![row("b1", 1)])]).await;
        once(&bench.companion, |page| page.rows.len() == 1).await;
        let before = asked_of(&bench, "birch");
        change(&bench, "birch", |machine| {
            machine.error = Some(error.clone())
        });
        let failed = async {
            while asked_of(&bench, "birch") == before {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        failed.await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        let page = all(&bench.companion).await;
        assert_eq!(state_of(&page, "birch"), MachineState::Answers, "{error:?}");
        change(&bench, "birch", |machine| machine.error = None);
        tokio::time::sleep(LINKS_EVERY * 2).await;
        change(&bench, "birch", |machine| {
            machine.error = Some(error.clone())
        });
        let page = once(&bench.companion, |page| {
            state_of(page, "birch") == MachineState::TooOld
        })
        .await;
        let sentence = page.machines[0].sentence.as_deref().expect("a sentence");
        assert!(sentence.contains("If that stays so"), "{sentence}");
        bench.companion.stop(running).await;
    }
}

/// keeper's access could not be checked: what was read stands with its age,
/// Settings does not say it is off, it can be switched off, and T3's command line
/// is not run over and over.
#[tokio::test(start_paused = true)]
async fn access_that_cannot_be_checked_is_not_said_to_be_off() {
    let (bench, running) = shown(vec![], vec![("birch", vec![waiting("b1", 1)])]).await;
    once(&bench.companion, |page| page.rows.len() == 1).await;
    for _ in 0..500 {
        let no = CompanionError::Refused(keeper_ports::companion::Refusal::new("no"));
        bench.fake.fail_next("list_access", no);
    }
    let checks = || {
        let calls = bench.fake.linked_calls().into_iter();
        calls.filter(|(call, _)| *call == "list_access").count()
    };
    // Whatever starts the look anew: here the person connects again.
    bench
        .companion
        .notices()
        .connection_is(crate::Connection::Connected);
    let before = checks();
    let hour = Duration::from_secs(3_600);
    tokio::time::sleep(hour).await;
    let most = hour.as_secs() / ASK_AGAIN.as_secs() + 2;
    let more = checks() - before;
    assert!((3..=most as usize).contains(&more), "{more}");
    bench.clock.set(1_000 + 3_600_000);
    let page = all(&bench.companion).await;
    assert_eq!(page.rows[0].machine.old_ms, Some(1_000));

    let said = machines::access(&bench.companion).await;
    assert_eq!(said.access, OtherMachinesAccess::Unknown);
    assert!(said
        .sentence
        .expect("a sentence")
        .contains("Switch this off"));
    let _ = machines::other_machines(&bench.companion, OFF).await;
    assert!(bench.fake.commands().contains(&Command::RevokeList));
    assert!(all(&bench.companion).await.rows.is_empty());
    bench.companion.stop(running).await;
}

/// A subagent has no row, and a whole list names none: that one ended is no
/// reason to read it.
#[tokio::test(start_paused = true)]
async fn a_subagent_that_ends_reads_no_whole_list() {
    let child = |id: String| ThreadRecord {
        subagent_of: Some("b1".to_owned()),
        ..working(&id, 1)
    };
    let first = vec![working("b1", 1), child("s0".to_owned())];
    let (bench, running) = shown(vec![], vec![("birch", first)]).await;
    once(&bench.companion, |page| page.rows.len() == 1).await;
    let (_, before) = asked_of(&bench, "birch");
    for n in 1..=10 {
        change(&bench, "birch", |machine| {
            machine.threads = vec![working("b1", 1), child(format!("s{n}"))];
        });
        tokio::time::sleep(LIVE_UNSEEN).await;
    }
    let (_, after) = asked_of(&bench, "birch");
    assert!(after - before <= 3, "{} whole lists", after - before);
    bench.companion.stop(running).await;
}

/// On a machine whose whole list is cut, a conversation that ended there is in no
/// list any more: what goes on names it not, so it neither works nor waits.
#[tokio::test(start_paused = true)]
async fn a_cut_list_leaves_no_ended_conversation_waiting() {
    let rows = vec![waiting("b1", 1), working("b2", 2)];
    let bench = world(vec![], vec![("birch", rows)]);
    change(&bench, "birch", |machine| machine.complete = false);
    let running = following(&bench).await;
    machines::other_machines(&bench.companion, ON)
        .await
        .expect("on");
    let page = once(&bench.companion, |page| page.rows.len() == 2).await;
    assert_eq!(page.rows[0].state, ThreadState::NeedsYou);
    change(&bench, "birch", |machine| {
        machine.threads = vec![working("b2", 2)];
    });
    tokio::time::sleep(LIVE_UNSEEN * 2).await;
    let page = all(&bench.companion).await;
    let states = page.rows.iter().map(|row| (row.id.as_str(), row.state));
    let state = |id: &str| states.clone().find(|(of, _)| *of == id);
    assert_eq!(state("b2"), Some(("b2", ThreadState::Working)));
    assert_eq!(state("b1"), Some(("b1", ThreadState::Idle)));
    bench.companion.stop(running).await;
}

/// Core-B1: queuing switch-on while disconnect is revoking the list credential
/// cannot leave a new list grant stored or restore the list on reconnect.
#[tokio::test(start_paused = true)]
async fn disconnect_and_concurrent_switch_on_leave_list_off_after_reconnect() {
    let (bench, running) = shown(vec![row("t1", 1)], vec![("birch", vec![row("b1", 1)])]).await;
    once(&bench.companion, |page| page.rows.len() == 2).await;

    let hold = bench.fake.hold("revoke_list");
    let c1 = Arc::clone(&bench.companion);
    let disconnecting = tokio::spawn(async move { connect::disconnect(&c1).await });
    // Let disconnect enter `revoke_list` and park on `hold`.
    tokio::task::yield_now().await;
    tokio::time::sleep(Duration::from_millis(10)).await;

    let c2 = Arc::clone(&bench.companion);
    let switching_on = tokio::spawn(async move { machines::other_machines(&c2, ON).await });
    tokio::task::yield_now().await;
    tokio::time::sleep(Duration::from_millis(10)).await;

    hold.release();
    disconnecting
        .await
        .expect("disconnect joined")
        .expect("disconnected");
    let switch_result = switching_on.await.expect("switch joined");
    assert_eq!(
        switch_result,
        Err(Fault::Unavailable(CompanionReason::NotConnected)),
        "queued switch-on must observe the completed disconnect"
    );

    connect::connect(&bench.companion)
        .await
        .expect("reconnected");
    let settings_state = machines::access(&bench.companion).await;
    assert_eq!(settings_state.access, OtherMachinesAccess::Off);
    assert!(all(&bench.companion).await.machines.is_empty());
    bench.companion.stop(running).await;
}

/// Core-S2: healthy polling revisits `list_access` when the stored expiry enters
/// the renewal window without waiting for a restart or Settings visit.
#[tokio::test(start_paused = true)]
async fn healthy_polling_revisits_renewal_window_without_settings() {
    let day = 24 * 60 * 60 * 1000;
    let bench = world(vec![], vec![("birch", vec![row("b1", 1)])]);
    bench.clock.set(10 * day);
    bench.fake.script(|script| {
        script.list = ListAccess::Holds {
            expires_at_ms: 14 * day,
        };
    });
    let running = following(&bench).await;
    once(&bench.companion, |page| page.rows.len() == 1).await;

    let checks = || {
        bench
            .fake
            .linked_calls()
            .into_iter()
            .filter(|(call, _)| *call == "list_access")
            .count()
    };
    let before = checks();
    // Advance clock to 12 days (2 days before 14-day expiry -> inside 3-day renewal window)
    // and have the server return a renewed expiry at 42 days.
    bench.clock.set(12 * day);
    bench.fake.script(|script| {
        script.list = ListAccess::Holds {
            expires_at_ms: 42 * day,
        };
    });
    tokio::time::sleep(LINKS_EVERY * 2).await;
    assert!(
        checks() > before,
        "healthy polling must call list_access upon crossing the renewal threshold"
    );
    let after = checks();
    // Once renewed to 42 days, subsequent healthy ticks do not spam list_access.
    tokio::time::sleep(LINKS_EVERY * 2).await;
    assert_eq!(checks(), after);
    bench.companion.stop(running).await;
}

/// Core-S3: a late `linked_threads` reply that completes after a links refresh
/// marked the machine expired must not overwrite the expired state or freshness.
#[tokio::test(start_paused = true)]
async fn late_reply_after_expiry_keeps_machine_expired_and_old() {
    let (bench, running) = shown(vec![], vec![("birch", vec![row("b1", 1)])]).await;
    once(&bench.companion, |page| page.rows.len() == 1).await;
    assert_eq!(all(&bench.companion).await.rows[0].machine.old_ms, None);

    // Hold the next poll of birch while it is still answering.
    let hold = bench.fake.hold("linked_threads:birch");
    let calls_before = asked_of(&bench, "birch");
    tokio::time::sleep(LIVE_UNSEEN + Duration::from_secs(5)).await;
    assert!(
        asked_of(&bench, "birch") > calls_before,
        "poll started and parked on hold"
    );

    // While the poll is in flight, links refresh marks birch expired.
    change(&bench, "birch", |machine| {
        machine.state = LinkState::Expired;
    });
    bench.clock.set(100_000);
    tokio::time::sleep(LINKS_EVERY + Duration::from_secs(5)).await;
    let mid = all(&bench.companion).await;
    assert_eq!(mid.machines[0].state, MachineState::Expired);
    assert_eq!(mid.rows[0].machine.old_ms, Some(1_000));

    // Now release the stale in-flight reply: state and heard time must stay expired/old.
    bench.clock.set(200_000);
    hold.release();
    tokio::time::sleep(Duration::from_secs(5)).await;
    let after = all(&bench.companion).await;
    assert_eq!(after.machines[0].state, MachineState::Expired);
    assert_eq!(after.rows[0].machine.old_ms, Some(1_000));
    bench.companion.stop(running).await;
}

/// Core-S3: removing a machine in one links refresh and reinserting the same id
/// in the next refresh allocates a fresh insertion identity and generation so a
/// parked live poll from before removal cannot apply stale rows or leave the
/// replacement stuck in live-only polling without its idle conversations.
#[tokio::test(start_paused = true)]
async fn removal_and_reinsertion_reject_in_flight_poll_from_earlier_link() {
    let old_live = working("old-live", 1);
    let mut old_idle = row("old-idle", 1);
    old_idle.active = false;
    let mut stale_row = working("stale-old", 1);
    stale_row.title = "Stale from earlier link".into();
    let mut fresh_idle = row("fresh-idle", 2);
    fresh_idle.active = false;
    fresh_idle.title = "Fresh idle from replacement link".into();
    let fresh_live = working("fresh-live", 3);

    let (bench, running) = shown(vec![], vec![("birch", vec![old_live, old_idle])]).await;
    once(&bench.companion, |page| page.rows.len() == 2).await;

    // Queue a captured old reply and hold the next LIVE poll of birch.
    bench.fake.linked_reply_next(
        "birch",
        Ok(keeper_ports::companion::LinkedThreads {
            threads: vec![stale_row],
            projects: Vec::new(),
            complete: true,
        }),
    );
    let hold_old = bench.fake.hold("linked_threads:birch");
    let before = asked_of(&bench, "birch");
    // Sleep past maximum jittered LIVE_UNSEEN (60s * 1.1 = 66s).
    tokio::time::sleep(LIVE_UNSEEN + Duration::from_secs(10)).await;
    assert!(
        asked_of(&bench, "birch").0 > before.0,
        "live poll parked on hold: before={before:?} now={:?}",
        asked_of(&bench, "birch")
    );

    // Refresh 1 removes birch completely (past max jittered LINKS_EVERY = 66s).
    bench.fake.script(|script| {
        script.machines.clear();
    });
    tokio::time::sleep(LINKS_EVERY + Duration::from_secs(10)).await;
    assert!(all(&bench.companion).await.machines.is_empty());

    // Refresh 2 reinserts birch with empty state and new threads (including idle).
    // Install a new hold for the replacement's first poll BEFORE releasing `hold_old`.
    bench.clock.set(500_000);
    let hold_replacement = bench.fake.hold("linked_threads:birch");
    bench.fake.script({
        let fresh_idle = fresh_idle.clone();
        let fresh_live = fresh_live.clone();
        move |script| {
            script.machines.insert(
                "birch".to_owned(),
                FakeMachine {
                    projects: vec![project()],
                    ..FakeMachine::answering("birch", vec![fresh_idle, fresh_live])
                },
            );
        }
    });
    tokio::time::sleep(LINKS_EVERY + Duration::from_secs(10)).await;
    let mid = asked_of(&bench, "birch");

    // Release ONLY the stale live poll from before removal: it must be rejected
    // (zero stale rows, no heard timestamp), and the replacement must issue a
    // FULL poll (not live-only) that parks on `hold_replacement`.
    hold_old.release();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let while_held = all(&bench.companion).await;
    assert!(
        while_held.rows.is_empty(),
        "stale live reply must not publish rows: {:?}",
        while_held.rows.iter().map(|r| &r.id).collect::<Vec<_>>()
    );
    let birch = while_held
        .machines
        .iter()
        .find(|m| m.environment_id == "birch")
        .expect("replacement birch entry");
    assert_eq!(
        birch.heard_at_ms, None,
        "stale live reply must not publish a heard_at_ms on the replacement"
    );
    let after_old = asked_of(&bench, "birch");
    assert_eq!(
        after_old.0, mid.0,
        "replacement must not inherit live-only polling: mid={mid:?} after={after_old:?}"
    );
    assert!(
        after_old.1 > mid.1,
        "replacement must issue an immediate full poll: mid={mid:?} after={after_old:?}"
    );

    // Release the replacement's full poll: both idle and live rows arrive well
    // before the old 5-minute WHOLE_EVERY deadline.
    hold_replacement.release();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let page = all(&bench.companion).await;
    assert!(
        page.rows.iter().any(|r| r.id == "fresh-idle"),
        "replacement full poll delivered idle row immediately"
    );
    assert!(
        page.rows.iter().any(|r| r.id == "fresh-live"),
        "replacement full poll delivered live row"
    );
    assert!(
        !page.rows.iter().any(|r| r.id == "stale-old"),
        "stale row never entered replacement"
    );
    bench.companion.stop(running).await;
}

/// Core-S3: discarding a stale first full list on an expiry-only refresh does
/// not push `whole_at` five minutes out (it immediately fetches a fresh full
/// list including idle rows), and a stale error across replacement does not
/// apply failure backoff.
#[tokio::test(start_paused = true)]
async fn discarded_full_list_and_stale_error_do_not_corrupt_schedule() {
    let mut idle = row("idle-1", 1);
    idle.active = false;
    idle.title = "Idle conversation".into();
    let active = working("live-1", 2);

    // Part A: Queue a captured stale reply and hold the first full list while expiry rotates.
    let bench = world(vec![], vec![("birch", vec![idle.clone(), active.clone()])]);
    bench.fake.linked_reply_next(
        "birch",
        Ok(keeper_ports::companion::LinkedThreads {
            threads: vec![working("stale-first", 1)],
            projects: Vec::new(),
            complete: true,
        }),
    );
    let hold_first = bench.fake.hold("linked_threads:birch");
    let running = following(&bench).await;
    machines::other_machines(&bench.companion, ON)
        .await
        .expect("on");
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if asked_of(&bench, "birch").1 >= 1 {
            break;
        }
    }
    assert!(asked_of(&bench, "birch").1 >= 1, "first full poll started");

    // Expiry-only links refresh rotates birch's generation while state stays Answers.
    change(&bench, "birch", |m| {
        m.expires_at_ms = Some(m.expires_at_ms.unwrap_or(0) + 1_000_000);
    });
    tokio::time::sleep(LINKS_EVERY + Duration::from_secs(10)).await;

    // Release the stale first full list: it is discarded, and the worker
    // immediately fetches a fresh full list (including `idle-1`) well before WHOLE_EVERY.
    let full_before = asked_of(&bench, "birch").1;
    hold_first.release();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(
        asked_of(&bench, "birch").1 > full_before,
        "fresh full poll ran immediately after discarded first full list"
    );
    let page = all(&bench.companion).await;
    assert!(
        !page.rows.iter().any(|r| r.id == "stale-first"),
        "stale first full list was discarded"
    );
    assert!(
        page.rows.iter().any(|r| r.id == "idle-1"),
        "fresh full list (with idle row) must run immediately after discarded full poll"
    );

    // Part B: Queue an actual `PeerUnreachable` error for a held live poll,
    // rotate expiry while in flight, then release the stale error: birch stays
    // Answers with zero failure backoff and polls on its normal cadence.
    bench.fake.linked_reply_next(
        "birch",
        Err(keeper_ports::companion::CompanionError::PeerUnreachable),
    );
    let hold_err = bench.fake.hold("linked_threads:birch");
    let calls_before = asked_of(&bench, "birch");
    tokio::time::sleep(LIVE_UNSEEN + Duration::from_secs(10)).await;
    assert!(
        asked_of(&bench, "birch").0 > calls_before.0,
        "error poll parked"
    );

    change(&bench, "birch", |m| {
        m.expires_at_ms = Some(m.expires_at_ms.unwrap_or(0) + 2_000_000);
    });
    tokio::time::sleep(LINKS_EVERY + Duration::from_secs(10)).await;
    let calls_at_release = asked_of(&bench, "birch");
    hold_err.release();
    // Since the error is discarded with zero backoff, the replacement polls again
    // promptly (no 60-second failure backoff added on top of the already-elapsed cadence).
    tokio::time::sleep(Duration::from_secs(5)).await;
    let after = all(&bench.companion).await;
    assert_eq!(
        after.machines[0].state,
        MachineState::Answers,
        "stale error from previous generation must not mark replacement Silent"
    );
    let calls_after = asked_of(&bench, "birch");
    assert!(
        calls_after.0 + calls_after.1 > calls_at_release.0 + calls_at_release.1,
        "replacement polled promptly without failure backoff: before={calls_at_release:?} after={calls_after:?}"
    );
    bench.companion.stop(running).await;
}

/// Core-S4: remote `companion.transcript` (initial and incremental) and cold-path
/// mutations naming a remote environment refuse with `OTHER_MACHINE` and zero server calls.
#[tokio::test(start_paused = true)]
async fn remote_transcript_and_cold_mutations_refuse_without_server_call() {
    // Cold companion: neither listing nor probe has established local identity yet.
    let bench = world(vec![row("x", 1)], vec![("birch", vec![row("x", 1)])]);
    let companion = &bench.companion;
    let before = (bench.fake.commands(), bench.fake.calls());

    let org = OrganizeInput {
        thread_id: "x".to_owned(),
        environment_id: Some("birch".to_owned()),
        change: OrganizeChange::Pin,
        snoozed_until_ms: None,
    };
    assert_eq!(
        organize::organize(companion, org).await,
        Err(Fault::OtherMachine)
    );
    let save = SaveInput {
        thread_id: "x".to_owned(),
        environment_id: Some("birch".to_owned()),
    };
    assert_eq!(
        history::save(companion, save).await,
        Err(Fault::OtherMachine)
    );
    let send_in = SendInput {
        thread_id: "x".to_owned(),
        environment_id: Some("birch".to_owned()),
        text: "hello".to_owned(),
        command_id: "c1".to_owned(),
        message_id: None,
    };
    assert_eq!(
        send::send(companion, send_in).await,
        Err(Fault::OtherMachine)
    );
    let stop_in = StopInput {
        thread_id: "x".to_owned(),
        environment_id: Some("birch".to_owned()),
        command_id: None,
    };
    assert_eq!(
        send::stop(companion, stop_in).await,
        Err(Fault::OtherMachine)
    );
    for after_sequence in [None, Some(1)] {
        let tx = keeper_companion_api::TranscriptInput {
            thread_id: "x".to_owned(),
            environment_id: Some("birch".to_owned()),
            after_sequence,
        };
        assert_eq!(
            crate::transcript::transcript(companion, tx).await,
            Err(Fault::OtherMachine)
        );
    }
    assert_eq!(
        (bench.fake.commands(), bench.fake.calls()),
        before,
        "no server call may occur before refusing a remote environment"
    );
}
