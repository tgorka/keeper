use std::sync::Arc;

use super::*;

/// What the pages of a test were told, each under its window's number.
#[derive(Clone, Default)]
pub(in crate::messages_window) struct Told(Arc<Mutex<Vec<String>>>);

impl Told {
    /// The page of window `n`.
    pub(in crate::messages_window) fn page(&self, n: u64) -> Hears {
        let told = self.clone();
        Box::new(move |said| {
            let said = match said {
                MessagesPageVm::Room { room_id, .. } => room_id,
                other => format!("{other:?}"),
            };
            told.0.lock().expect("told").push(format!("{n}: {said}"));
            true
        })
    }

    pub(in crate::messages_window) fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().expect("told"))
    }
}

pub(in crate::messages_window) fn room(id: &str) -> Asked {
    Asked {
        account_id: "01J8ACCOUNT".to_owned(),
        room_id: format!("!{id}:h"),
    }
}

/// A page that is gone: nothing it is told arrives.
fn dead() -> Hears {
    Box::new(|_| false)
}

/// Where the machine is, in one word.
fn at(machine: &Machine) -> String {
    match &machine.life {
        Life::Closed => "closed".to_owned(),
        Life::Opening { n, room: None } => format!("opening {n}"),
        Life::Opening { n, room: Some(to) } => format!("opening {n} for {}", to.room_id),
        Life::Shown { n, page } if page.heard < machine.closes => {
            format!("shown {n}, rooms {}, asked to close", page.rooms)
        }
        Life::Shown { n, page } => format!("shown {n}, rooms {}", page.rooms),
        Life::Leaving { n, has_time: true } => format!("leaving {n} in its time"),
        Life::Leaving { n, .. } => format!("leaving {n}"),
    }
}

/// The machine in each of its states, its window the second one: whatever is of
/// window 1 is of one that is gone.
fn in_state(state: &str, told: &Told) -> Machine {
    let mut machine = Machine::default();
    let mut on = |event| machine.on(event);
    on(Event::Asked(room("old")));
    on(Event::Gone(1));
    if state != "closed" {
        assert_eq!(on(Event::Asked(room("one"))), Act::Build(2));
    }
    if !["closed", "opening 2"].contains(&state) {
        on(Event::Listens(2, told.page(2)));
    }
    if state == CLOSING {
        assert_eq!(on(Event::Closes(2)), Act::HoldAndWatch(1));
    }
    if state.starts_with("leaving") {
        assert_eq!(on(Event::Leaves { n: 2, rooms: 0 }), Act::MayLeave);
    }
    if state == "leaving 2" {
        assert_eq!(on(Event::Late(2)), Act::End);
    }
    assert_eq!(at(&machine), state);
    told.take();
    machine
}

const CLOSING: &str = "shown 2, rooms 0, asked to close";
const LEAVES: &str = "leaving 2 in its time";
const STATES: [&str; 6] = [
    "closed",
    "opening 2",
    "shown 2, rooms 0",
    CLOSING,
    LEAVES,
    "leaving 2",
];

/// Every event in every state: where it leads, what is to be done and what the page
/// is told.
#[test]
fn each_event_in_each_state() {
    let nothing = Act::Nothing;
    type Row = (&'static str, Act, &'static [&'static str]);
    type Case = (&'static str, fn(&Told) -> Event, [Row; 6]);
    let table: Vec<Case> = vec![
        (
            "a room is asked for",
            |_| Event::Asked(room("two")),
            [
                ("opening 2", Act::Build(2), &[]),
                ("opening 2 for !two:h", Act::Raise(2), &[]),
                ("shown 2, rooms 1", Act::Raise(2), &["2: !two:h"]),
                (CLOSING, Act::Wait(2), &[]),
                (LEAVES, Act::Wait(2), &[]),
                ("leaving 2", Act::Wait(2), &[]),
            ],
        ),
        (
            "the window could not be built",
            |_| Event::Failed(2),
            [
                ("closed", nothing, &[]),
                ("closed", nothing, &[]),
                ("shown 2, rooms 0", nothing, &[]),
                (CLOSING, nothing, &[]),
                (LEAVES, nothing, &[]),
                ("leaving 2", nothing, &[]),
            ],
        ),
        (
            "its page loads",
            |_| Event::Loads(2),
            [
                ("closed", nothing, &[]),
                ("opening 2", nothing, &[]),
                ("opening 2", nothing, &[]),
                ("opening 2", nothing, &[]),
                (LEAVES, nothing, &[]),
                ("leaving 2", nothing, &[]),
            ],
        ),
        (
            "its page listens",
            |told| Event::Listens(2, told.page(2)),
            [
                ("closed", nothing, &[]),
                ("shown 2, rooms 0", nothing, &[]),
                ("shown 2, rooms 0", nothing, &[]),
                ("shown 2, rooms 0", nothing, &[]),
                // A page that is late does not bring a window back.
                (LEAVES, nothing, &[]),
                ("leaving 2", nothing, &[]),
            ],
        ),
        (
            "the person closes it",
            |_| Event::Closes(2),
            [
                ("closed", Act::LetClose, &[]),
                ("leaving 2", Act::LetClose, &[]),
                (CLOSING, Act::HoldAndWatch(1), &["2: CloseAsked"]),
                (CLOSING, Act::HoldAndWatch(2), &["2: CloseAsked"]),
                (LEAVES, Act::Hold, &[]),
                // It was ended, and is still there: whoever closes it closes it.
                ("leaving 2", Act::LetClose, &[]),
            ],
        ),
        (
            "its page heard",
            |_| Event::Heard(2),
            [
                ("closed", nothing, &[]),
                ("opening 2", nothing, &[]),
                ("shown 2, rooms 0", nothing, &[]),
                ("shown 2, rooms 0", nothing, &[]),
                (LEAVES, nothing, &[]),
                ("leaving 2", nothing, &[]),
            ],
        ),
        (
            "its page was silent",
            |_| Event::Silent { n: 2, close: 1 },
            [
                ("closed", nothing, &[]),
                ("opening 2", nothing, &[]),
                ("leaving 2", Act::End, &[]),
                ("leaving 2", Act::End, &[]),
                (LEAVES, nothing, &[]),
                ("leaving 2", nothing, &[]),
            ],
        ),
        (
            "its page wants to leave",
            |_| Event::Leaves { n: 2, rooms: 0 },
            [
                ("closed", nothing, &[]),
                ("opening 2", nothing, &[]),
                (LEAVES, Act::MayLeave, &[]),
                (LEAVES, Act::MayLeave, &[]),
                (LEAVES, nothing, &[]),
                ("leaving 2", nothing, &[]),
            ],
        ),
        (
            "its page has left",
            |_| Event::Left(2),
            [
                ("closed", nothing, &[]),
                ("opening 2", nothing, &[]),
                // It was not told that it may.
                ("shown 2, rooms 0", nothing, &[]),
                (CLOSING, nothing, &[]),
                ("leaving 2", Act::End, &[]),
                ("leaving 2", Act::End, &[]),
            ],
        ),
        (
            "its time to leave is over",
            |_| Event::Late(2),
            [
                ("closed", nothing, &[]),
                ("opening 2", nothing, &[]),
                ("shown 2, rooms 0", nothing, &[]),
                (CLOSING, nothing, &[]),
                ("leaving 2", Act::End, &[]),
                ("leaving 2", Act::End, &[]),
            ],
        ),
        (
            "it is gone",
            |_| Event::Gone(2),
            [
                ("closed", nothing, &[]),
                ("closed", nothing, &[]),
                ("closed", nothing, &[]),
                ("closed", nothing, &[]),
                ("closed", nothing, &[]),
                ("closed", nothing, &[]),
            ],
        ),
        (
            "its room ended",
            |_| Event::Tell(2, MessagesPageVm::RoomEnded),
            [
                ("closed", nothing, &[]),
                ("opening 2", nothing, &[]),
                ("shown 2, rooms 0", nothing, &["2: RoomEnded"]),
                (CLOSING, nothing, &["2: RoomEnded"]),
                (LEAVES, nothing, &[]),
                ("leaving 2", nothing, &[]),
            ],
        ),
        (
            "an account signed out",
            |_| Event::AccountEnded("a".to_owned()),
            [
                ("closed", nothing, &[]),
                ("opening 2", nothing, &[]),
                (
                    "shown 2, rooms 0",
                    nothing,
                    &[r#"2: AccountEnded { account_id: "a" }"#],
                ),
                (
                    CLOSING,
                    nothing,
                    &[r#"2: AccountEnded { account_id: "a" }"#],
                ),
                (LEAVES, nothing, &[]),
                ("leaving 2", nothing, &[]),
            ],
        ),
    ];
    for (what, event, rows) in table {
        for (from, (to, act, said)) in STATES.into_iter().zip(rows) {
            let told = Told::default();
            let mut machine = in_state(from, &told);
            let did = machine.on(event(&told));
            let is = (at(&machine), did, told.take());
            let said: Vec<String> = said.iter().map(|&said| said.to_owned()).collect();
            assert_eq!(is, (to.to_owned(), act, said), "{what}, {from}");
        }
    }
}

/// Whatever is of another window changes nothing in any state, and its page is told
/// nothing: not the last window's late end, page or timer, nor a number that never
/// was.
#[test]
fn what_is_of_another_window_does_nothing() {
    for state in STATES {
        for n in [0, 1, 3, u64::MAX] {
            let told = Told::default();
            let events: Vec<Event> = vec![
                Event::Failed(n),
                Event::Loads(n),
                Event::Listens(n, told.page(n)),
                Event::Heard(n),
                Event::Silent { n, close: 1 },
                Event::Leaves { n, rooms: 0 },
                Event::Left(n),
                Event::Late(n),
                Event::Gone(n),
                Event::Tell(n, MessagesPageVm::RoomEnded),
            ];
            let mut machine = in_state(state, &told);
            for event in events {
                assert_eq!(machine.on(event), Act::Nothing, "{state} {n}");
                assert_eq!(at(&machine), state, "{n}");
            }
            // One that is closed and is not this one just closes.
            assert_eq!(machine.on(Event::Closes(n)), Act::LetClose);
            assert_eq!(at(&machine), state, "{n}");
            assert!(told.take().is_empty(), "{state} {n}");
        }
    }
}

/// The orders a room and a leave can come in. Either the page hears of the room and
/// stays, or it leaves and the room waits for the next window.
#[test]
fn a_room_and_a_leave_in_either_order() {
    let told = Told::default();
    let mut machine = in_state("shown 2, rooms 0", &told);
    machine.on(Event::Asked(room("two")));
    assert_eq!(
        machine.on(Event::Leaves { n: 2, rooms: 0 }),
        Act::Nothing,
        "it has not heard of the room yet"
    );
    assert_eq!(machine.on(Event::Leaves { n: 2, rooms: 1 }), Act::MayLeave);
    assert_eq!(machine.on(Event::Asked(room("three"))), Act::Wait(2));
    assert_eq!(
        told.take(),
        ["2: !two:h"],
        "a window that goes is told no room"
    );
    machine.on(Event::Gone(2));
    assert_eq!(machine.on(Event::Asked(room("three"))), Act::Build(3));
    // The page of the window that is gone, and its end once more.
    machine.on(Event::Listens(2, told.page(2)));
    machine.on(Event::Gone(2));
    machine.on(Event::Listens(3, told.page(3)));
    machine.on(Event::Asked(room("four")));
    assert_eq!(told.take(), ["3: !four:h"]);
}

/// A page is told of the last room asked for while it loaded, once, and counts it.
#[test]
fn a_page_that_loads_is_told_the_last_room_once() {
    let told = Told::default();
    let mut machine = in_state("opening 2", &told);
    machine.on(Event::Asked(room("two")));
    machine.on(Event::Asked(room("three")));
    machine.on(Event::Listens(2, told.page(2)));
    assert_eq!(told.take(), ["2: !three:h"]);
    assert_eq!(at(&machine), "shown 2, rooms 1");
    // It loads again: it stands where it stood, and counts anew.
    machine.on(Event::Loads(2));
    machine.on(Event::Listens(2, told.page(2)));
    assert!(told.take().is_empty());
    assert_eq!(machine.on(Event::Leaves { n: 2, rooms: 0 }), Act::MayLeave);
}

/// A page that is gone without a word: a room waits for the one that loads in its
/// place, and a close is not left to it.
#[test]
fn a_page_that_is_gone_takes_nothing_on_itself() {
    let told = Told::default();
    let mut machine = in_state("opening 2", &told);
    machine.on(Event::Listens(2, dead()));
    assert_eq!(machine.on(Event::Asked(room("two"))), Act::Raise(2));
    assert_eq!(at(&machine), "opening 2 for !two:h");
    machine.on(Event::Listens(2, dead()));
    assert_eq!(at(&machine), "opening 2 for !two:h");
    machine.on(Event::Listens(2, told.page(2)));
    assert_eq!(told.take(), ["2: !two:h"]);

    machine.on(Event::Listens(2, dead()));
    assert_eq!(machine.on(Event::Closes(2)), Act::LetClose);
    assert_eq!(at(&machine), "leaving 2");
}

/// Who asks for a room while nobody knows whether the page of a window that is closed
/// still listens waits, and the room is lost with neither: it goes to the page that
/// heard, or to the window after the one that was silent.
#[test]
fn a_room_waits_for_the_answer_to_a_close() {
    let told = Told::default();
    let life = Lived::default();
    life.on(Event::Asked(room("one")));
    life.on(Event::Listens(1, told.page(1)));
    let closed_and_asked = || {
        let Act::HoldAndWatch(close) = life.on(Event::Closes(1)) else {
            panic!("the page is there");
        };
        assert_eq!(life.on(Event::Asked(room("two"))), Act::Wait(1));
        assert!(!life.is_settled(1));
        close
    };
    closed_and_asked();
    life.on(Event::Heard(1));
    assert!(life.is_settled(1));
    assert_eq!(life.on(Event::Asked(room("two"))), Act::Raise(1));
    assert_eq!(told.take(), ["1: CloseAsked", "1: !two:h"]);

    let close = closed_and_asked();
    assert_eq!(life.on(Event::Silent { n: 1, close }), Act::End);
    assert!(!life.is_settled(1), "not before it is gone");
    life.on(Event::Gone(1));
    assert!(life.is_settled(1));
    assert_eq!(life.on(Event::Asked(room("two"))), Act::Build(2));
    assert_eq!(told.take(), ["1: CloseAsked"]);
}

/// Each close is answered for itself: what was heard once is not silent later, and
/// what is asked after is.
#[test]
fn a_silence_is_of_the_close_that_was_asked() {
    let told = Told::default();
    let mut machine = in_state("shown 2, rooms 0", &told);
    assert_eq!(machine.on(Event::Closes(2)), Act::HoldAndWatch(1));
    machine.on(Event::Heard(2));
    assert_eq!(machine.on(Event::Closes(2)), Act::HoldAndWatch(2));
    assert_eq!(machine.on(Event::Silent { n: 2, close: 1 }), Act::Nothing);
    // Nor is a page silent that loaded since it was asked of the one before.
    machine.on(Event::Loads(2));
    machine.on(Event::Listens(2, told.page(2)));
    assert_eq!(machine.on(Event::Silent { n: 2, close: 2 }), Act::Nothing);
    assert_eq!(machine.on(Event::Closes(2)), Act::HoldAndWatch(3));
    // The page of the window before cannot say that this one heard.
    machine.on(Event::Heard(1));
    assert_eq!(machine.on(Event::Silent { n: 2, close: 3 }), Act::End);
    assert_eq!(at(&machine), "leaving 2");
}
