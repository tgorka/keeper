//! The life of the messages window, as one machine: every order in which its
//! window, its page and the person can act is decided here and nowhere else, and
//! nothing here knows Tauri.
//!
//! ```text
//!            asked for a room                its page listens
//!   Closed ───────────────────▶ Opening(n) ◀──────────────────▶ Shown(n)
//!     ▲                            │        its page loads again    │
//!     │                            │ closed                         │ its page leaves,
//!     │  the window is gone        ▼                                ▼ or is silent
//!     └────────────────────────────────────── Leaving(n) ◀──────────┘
//! ```
//!
//! `n` numbers the windows. Whatever comes from a window, its page or a timer
//! carries the number of the window it is of, and says nothing about another one: a
//! window's late end does not touch the next window, nor a late page or timer.
//!
//! A room asked for goes to a window that stays. In `Opening` it waits for the page;
//! in `Shown` the page is told, and counts: it may leave only having heard of every
//! room it was sent to. In `Leaving` no room is taken: whoever asks waits until the
//! window is gone, and gets the next one. Whoever asks while a page has not said that
//! it heard of a close waits for that: it is there and takes the room, or its window
//! goes.

use std::sync::{Mutex, PoisonError};

use super::{Asked, MessagesPageVm};

/// How a page is told something; `false` when it is gone.
pub(super) type Hears = Box<dyn Fn(MessagesPageVm) -> bool + Send>;

#[derive(Default)]
enum Life {
    #[default]
    Closed,
    /// The window is built, or its page loads again. `room` was asked for since, and
    /// the page is told as soon as it listens.
    Opening {
        n: u64,
        room: Option<Asked>,
    },
    Shown {
        n: u64,
        page: Page,
    },
    /// The window goes, whatever becomes of its page. `has_time`: the page still
    /// keeps what is unsent, and says when it is done.
    Leaving {
        n: u64,
        has_time: bool,
    },
}

/// A page that listens.
struct Page {
    hears: Hears,
    /// How many rooms it was sent to.
    rooms: u32,
    /// The last close it heard of, or that was asked before it.
    heard: u32,
}

impl Page {
    fn send(&mut self, room: Asked) -> bool {
        let told = (self.hears)(room.into());
        self.rooms += u32::from(told);
        told
    }
}

/// What happened, and to which window.
pub(super) enum Event {
    /// The person asks for this room.
    Asked(Asked),
    /// Window `n` could not be built.
    Failed(u64),
    /// The page of window `n` begins to load, for the first time or again.
    Loads(u64),
    /// The page of window `n` listens.
    Listens(u64, Hears),
    /// The person closes window `n`.
    Closes(u64),
    /// Its page heard of every close so far.
    Heard(u64),
    /// The time to hear of close `close` of window `n` is over.
    Silent { n: u64, close: u32 },
    /// The page of window `n` wants to leave, having heard of `rooms` rooms.
    Leaves { n: u64, rooms: u32 },
    /// The page of window `n` has left.
    Left(u64),
    /// The time to leave is over for window `n`.
    Late(u64),
    /// Window `n` is gone.
    Gone(u64),
    /// Something for the page of window `n` to know.
    Tell(u64, MessagesPageVm),
    /// This account signed out: for whichever page listens.
    AccountEnded(String),
}

/// What is to be done about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Act {
    Nothing,
    /// Build window `n` at the room asked for.
    Build(u64),
    /// Bring window `n` forward: its page is told where to go.
    Raise(u64),
    /// Window `n` is going, or nobody knows yet: ask again when it is settled
    /// ([`Lived::is_settled`]).
    Wait(u64),
    /// Let the window close.
    LetClose,
    /// Keep the window a moment longer: its page is leaving already.
    Hold,
    /// Keep the window, and say [`Event::Silent`] of this close when the time to hear
    /// of it is over.
    HoldAndWatch(u32),
    /// Its page may leave: say [`Event::Late`] when its time is over.
    MayLeave,
    /// End the window past its page.
    End,
}

#[derive(Default)]
struct Machine {
    life: Life,
    /// The number of the last window.
    last: u64,
    /// The number of the last close a page was asked for.
    closes: u32,
}

impl Machine {
    fn on(&mut self, event: Event) -> Act {
        let life = std::mem::take(&mut self.life);
        let (life, act) = self.next(life, event);
        self.life = life;
        act
    }

    /// The whole of the machine. What is not named here changes nothing: an event of
    /// another window, or one that comes too late.
    fn next(&mut self, life: Life, event: Event) -> (Life, Act) {
        use Life::{Closed, Leaving, Opening, Shown};
        match (life, event) {
            // A room.
            (Closed, Event::Asked(_)) => {
                self.last += 1;
                let n = self.last;
                (Opening { n, room: None }, Act::Build(n))
            }
            (Opening { n, .. }, Event::Asked(room)) => {
                let room = Some(room);
                (Opening { n, room }, Act::Raise(n))
            }
            (Shown { n, page }, Event::Asked(_)) if page.heard < self.closes => {
                (Shown { n, page }, Act::Wait(n))
            }
            (Shown { n, mut page }, Event::Asked(room)) => {
                if page.send(room.clone()) {
                    (Shown { n, page }, Act::Raise(n))
                } else {
                    // Nobody listens there any more: a page is loading in its place.
                    let room = Some(room);
                    (Opening { n, room }, Act::Raise(n))
                }
            }
            (Leaving { n, has_time }, Event::Asked(_)) => (Leaving { n, has_time }, Act::Wait(n)),

            // The window's page.
            (Opening { n, .. }, Event::Failed(of)) if n == of => (Closed, Act::Nothing),
            (Shown { n, .. }, Event::Loads(of)) if n == of => {
                (Opening { n, room: None }, Act::Nothing)
            }
            (Opening { n, room }, Event::Listens(of, hears)) if n == of => {
                let mut page = Page {
                    hears,
                    rooms: 0,
                    heard: self.closes,
                };
                match room {
                    Some(room) if !page.send(room.clone()) => {
                        let room = Some(room);
                        (Opening { n, room }, Act::Nothing)
                    }
                    _ => (Shown { n, page }, Act::Nothing),
                }
            }
            (Shown { n, .. }, Event::Listens(of, hears)) if n == of => {
                // It loaded again and nobody said so: as if it had been said.
                self.next(Opening { n, room: None }, Event::Listens(of, hears))
            }
            (Shown { n, page }, Event::Tell(of, said)) if n == of => {
                (page.hears)(said);
                (Shown { n, page }, Act::Nothing)
            }
            (Shown { n, page }, Event::AccountEnded(account_id)) => {
                (page.hears)(MessagesPageVm::AccountEnded { account_id });
                (Shown { n, page }, Act::Nothing)
            }

            // Closing.
            (Shown { n, page }, Event::Closes(of)) if n == of => {
                if (page.hears)(MessagesPageVm::CloseAsked) {
                    self.closes += 1;
                    (Shown { n, page }, Act::HoldAndWatch(self.closes))
                } else {
                    (Leaving { n, has_time: false }, Act::LetClose)
                }
            }
            (Opening { n, .. }, Event::Closes(of)) if n == of => {
                (Leaving { n, has_time: false }, Act::LetClose)
            }
            (life @ Leaving { n, has_time: true }, Event::Closes(of)) if n == of => {
                (life, Act::Hold)
            }
            (life, Event::Closes(_)) => (life, Act::LetClose),
            (Shown { n, mut page }, Event::Heard(of)) if n == of => {
                page.heard = self.closes;
                (Shown { n, page }, Act::Nothing)
            }
            (Shown { n, page }, Event::Silent { n: of, close })
                if n == of && page.heard < close =>
            {
                (Leaving { n, has_time: false }, Act::End)
            }
            (Shown { n, page }, Event::Leaves { n: of, rooms })
                if n == of && page.rooms == rooms =>
            {
                (Leaving { n, has_time: true }, Act::MayLeave)
            }
            (Leaving { n, .. }, Event::Left(of) | Event::Late(of)) if n == of => {
                (Leaving { n, has_time: false }, Act::End)
            }

            // The end of the window, however it came.
            (Opening { n, .. } | Shown { n, .. } | Leaving { n, .. }, Event::Gone(of))
                if n == of =>
            {
                (Closed, Act::Nothing)
            }

            (life, _) => (life, Act::Nothing),
        }
    }
}

/// The machine of this process's one messages window.
#[derive(Default)]
pub(super) struct Lived(Mutex<Machine>);

impl Lived {
    pub(super) fn on(&self, event: Event) -> Act {
        self.machine().on(event)
    }

    /// Whether window `n` takes rooms, or is gone: nobody waits for it any more.
    pub(super) fn is_settled(&self, n: u64) -> bool {
        let machine = self.machine();
        match &machine.life {
            Life::Leaving { n: now, .. } => *now != n,
            Life::Shown { n: now, page } => *now != n || page.heard >= machine.closes,
            Life::Closed | Life::Opening { .. } => true,
        }
    }

    fn machine(&self) -> std::sync::MutexGuard<'_, Machine> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
#[path = "life_tests.rs"]
pub(super) mod tests;
