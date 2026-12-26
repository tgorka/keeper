//! What ends an open keeper, what undoes that, and that the key goes last.

use keeper_vault::{BootNs, KeyName, Limits, RootInHand};

use super::{protection, refused, Device};
use crate::holder::{Holder, Reason, Refusal, State};

const SECOND: u64 = 1_000_000_000;
const MINUTE: u64 = 60 * SECOND;
const HOUR: u64 = 60 * MINUTE;
/// When the person unlocked: some hours after the boot.
const START: u64 = 5 * HOUR;
const DEADLINE: u64 = START + 72 * HOUR;

fn at(ns: u64) -> BootNs {
    BootNs(ns)
}

/// Unlocked at [`START`], with keeperd on the line.
fn open() -> (Device, Holder) {
    let device = Device::new();
    let mut holder = Holder::new();
    holder.hears(true, at(START));
    holder.opened(device.unlock(), at(START));
    (device, holder)
}

fn closing(reason: Reason, until: u64) -> State {
    let until = at(until);
    State::Closing { reason, until }
}

fn state_at(holder: &mut Holder, now: u64) -> State {
    holder.look(at(now));
    holder.state(at(now))
}

#[test]
fn it_starts_locked_and_gives_nothing() {
    let mut holder = Holder::new();
    let now = at(START);
    assert_eq!(holder.state(now), State::Locked);
    assert_eq!(holder.wake_at(now), None);
    assert_eq!(
        refused(holder.key(&KeyName::Database, now)),
        Refusal::Locked
    );
    assert_eq!(holder.answered(now), Err(Refusal::Locked));
    holder.lock(Reason::ByHand, now);
    holder.settled(now);
    holder.closed(now);
    holder.stop(now);
    assert_eq!(
        (holder.state(now), holder.may_wipe()),
        (State::Locked, None)
    );
}

#[test]
fn it_closes_ten_minutes_before_the_limit_and_shuts_at_it() {
    let (_, mut holder) = open();
    let deadline = at(DEADLINE);
    assert_eq!(holder.state(at(START)), State::Open { deadline });
    let begins = DEADLINE - 10 * MINUTE;
    assert_eq!(holder.wake_at(at(START)), Some(at(begins)));
    assert_eq!(state_at(&mut holder, begins - 1), State::Open { deadline });
    let expected = closing(Reason::Deadline, DEADLINE);
    assert_eq!(state_at(&mut holder, begins), expected);
    assert_eq!(holder.wake_at(at(begins)), Some(deadline));
    // Until then a person may come back, so nobody's readiness ends it.
    holder.settled(at(begins + 1));
    assert_eq!(state_at(&mut holder, DEADLINE - 1), expected);
    let reason = Reason::Deadline;
    assert_eq!(state_at(&mut holder, DEADLINE), State::Shutting { reason });
    assert!(holder.holds_key() && holder.may_wipe().is_none());
}

/// Whatever else happens, only a person's unlock moves the limit (O-1).
#[test]
fn nothing_but_a_person_moves_the_limit() {
    let (_, mut holder) = open();
    let deadline = at(DEADLINE);
    for hour in 1..60 {
        let now = at(START + hour * HOUR);
        holder.hears(false, now);
        holder.hears(true, now);
        holder.key(&KeyName::Database, now).map(|_| ()).unwrap();
        holder.settled(now);
        holder.closed(now);
        assert_eq!(holder.state(now), State::Open { deadline });
    }
    let later = at(START + 60 * HOUR);
    holder.answered(later).unwrap();
    let deadline = at(START + 132 * HOUR);
    assert_eq!(holder.state(later), State::Open { deadline });
}

/// The timer of a machine that slept is heard after everything else.
#[test]
fn a_limit_that_passed_in_sleep_counts_before_anything_is_done() {
    let late = at(DEADLINE + HOUR);
    let (device, mut holder) = open();
    // The system's question is no key, and it is too late for it.
    assert_eq!(holder.answered(late), Err(Refusal::NeedsKey));
    let expected = closing(Reason::Deadline, late.0 + MINUTE);
    assert_eq!(holder.state(late), expected);
    // What was typed is saved, and that is all that is waited for.
    holder.settled(late);
    let reason = Reason::Deadline;
    assert_eq!(holder.state(late), State::Shutting { reason });

    let (_, mut holder) = open();
    assert_eq!(state_at(&mut holder, late.0), expected);
    assert_eq!(
        state_at(&mut holder, late.0 + MINUTE),
        State::Shutting { reason }
    );

    // The key itself still opens it, until it shuts.
    let mut holder = Holder::new();
    holder.hears(true, at(START));
    holder.opened(device.unlock(), at(START));
    let root = device.unlock().hand_over();
    holder.given_again(&root, late).unwrap();
    let deadline = at(late.0 + 72 * HOUR);
    assert_eq!(holder.state(late), State::Open { deadline });
}

#[test]
fn a_clock_that_went_back_locks() {
    let (_, mut holder) = open();
    let expected = closing(Reason::Deadline, START - 1 + MINUTE);
    assert_eq!(state_at(&mut holder, START - 1), expected);
    let (_, mut holder) = open();
    assert_eq!(holder.answered(at(START - 1)), Err(Refusal::NeedsKey));
}

/// AD-15: the system's question ends a closing ahead of the limit, and only a
/// key ends one that somebody asked for.
#[test]
fn what_undoes_a_closing() {
    let soon = DEADLINE - 5 * MINUTE;
    let (_, mut holder) = open();
    assert_eq!(
        state_at(&mut holder, soon),
        closing(Reason::Deadline, DEADLINE)
    );
    holder.answered(at(soon)).unwrap();
    let deadline = at(soon + 72 * HOUR);
    assert_eq!(holder.state(at(soon)), State::Open { deadline });

    for reason in [Reason::ByHand, Reason::CutOff, Reason::Logout] {
        let (device, mut holder) = open();
        let now = START + HOUR;
        holder.lock(reason, at(now));
        let expected = closing(reason, now + 10 * MINUTE);
        assert_eq!(holder.state(at(now)), expected);
        // keeperd may be silent for a minute of it.
        assert_eq!(holder.wake_at(at(now)), Some(at(now + MINUTE)));
        assert_eq!(holder.answered(at(now + 1)), Err(Refusal::NeedsKey));
        assert_eq!(holder.state(at(now + 1)), expected);
        let root = device.unlock().hand_over();
        holder.given_again(&root, at(now + 2)).unwrap();
        let deadline = at(now + 2 + 72 * HOUR);
        assert_eq!(holder.state(at(now + 2)), State::Open { deadline });
    }
}

/// A lock by hand takes the place of the closing that was under way, and gives
/// it no more time.
#[test]
fn a_lock_in_a_closing_needs_the_key_from_then_on() {
    let (_, mut holder) = open();
    // Five minutes into an early closing: a real lock takes over without
    // shutting at once, and keeps the deadline as the outer bound.
    let now = DEADLINE - 5 * MINUTE;
    holder.look(at(DEADLINE - 10 * MINUTE));
    holder.lock(Reason::ByHand, at(now));
    assert_eq!(holder.state(at(now)), closing(Reason::ByHand, DEADLINE));
    assert_eq!(holder.wake_at(at(now)), Some(at(now + MINUTE)));
    assert_eq!(holder.answered(at(now)), Err(Refusal::NeedsKey));

    // A second lock while keeperd is already silent does not give it another minute.
    let (_, mut holder) = open();
    let start = START + HOUR;
    holder.lock(Reason::Logout, at(start));
    holder.lock(Reason::CutOff, at(start + 50 * SECOND));
    assert_eq!(
        holder.state(at(start + 50 * SECOND)),
        closing(Reason::CutOff, start + 10 * MINUTE)
    );
    assert_eq!(
        holder.wake_at(at(start + 50 * SECOND)),
        Some(at(start + MINUTE))
    );
    assert_eq!(
        state_at(&mut holder, start + MINUTE),
        State::Shutting {
            reason: Reason::CutOff
        }
    );
}

/// M2: a weaker lock never downgrades a stronger closing reason, while a
/// stronger one upgrades it (`CutOff > Logout > ByHand > Deadline`).
#[test]
fn a_weaker_lock_does_not_overwrite_a_stronger_reason() {
    let now = START + HOUR;
    for (first, second, expected) in [
        (Reason::CutOff, Reason::ByHand, Reason::CutOff),
        (Reason::CutOff, Reason::Logout, Reason::CutOff),
        (Reason::Logout, Reason::ByHand, Reason::Logout),
        (Reason::ByHand, Reason::Logout, Reason::Logout),
        (Reason::Logout, Reason::CutOff, Reason::CutOff),
        (Reason::ByHand, Reason::Deadline, Reason::ByHand),
    ] {
        let (_, mut holder) = open();
        holder.lock(first, at(now));
        holder.lock(second, at(now + 10 * SECOND));
        assert_eq!(
            holder.state(at(now + 10 * SECOND)),
            closing(expected, now + 10 * MINUTE),
            "{first:?} then {second:?}"
        );
    }
}

#[test]
fn shutting_is_undone_by_nothing_and_the_key_goes_last() {
    let (device, mut holder) = open();
    let now = at(START + HOUR);
    holder.lock(Reason::ByHand, now);
    // Said too early it means nothing.
    holder.closed(now);
    assert_eq!(holder.may_wipe(), None);
    holder.settled(now);
    let reason = Reason::ByHand;
    assert_eq!(holder.state(now), State::Shutting { reason });
    let root = device.unlock().hand_over();
    assert_eq!(holder.given_again(&root, now), Err(Refusal::Shutting));
    assert_eq!(holder.answered(now), Err(Refusal::Shutting));
    assert_eq!(
        refused(holder.key(&KeyName::Database, now)),
        Refusal::Shutting
    );
    holder.lock(Reason::CutOff, now);
    assert_eq!(holder.state(now), State::Shutting { reason });
    assert_eq!(holder.may_wipe(), None);

    holder.closed(now);
    assert_eq!(holder.may_wipe(), Some(reason));
    // Not "locked" before the key is gone.
    assert_eq!(holder.state(now), State::Shutting { reason });
    holder.wipe();
    assert_eq!(
        (holder.state(now), holder.holds_key()),
        (State::Locked, false)
    );
}

/// Whatever the reason: a minute to say something, and a minute to close.
#[test]
fn a_keeperd_that_does_not_answer_holds_nothing_up() {
    for reason in [Reason::ByHand, Reason::CutOff, Reason::Logout] {
        let (_, mut holder) = open();
        let now = START + HOUR;
        holder.lock(reason, at(now));
        let shuts = now + MINUTE;
        let expected = closing(reason, now + 10 * MINUTE);
        assert_eq!(state_at(&mut holder, shuts - 1), expected);
        assert_eq!(state_at(&mut holder, shuts), State::Shutting { reason });
        assert_eq!(holder.wake_at(at(shuts)), Some(at(shuts + MINUTE)));
        holder.look(at(shuts + MINUTE - 1));
        assert_eq!(holder.may_wipe(), None);
        holder.look(at(shuts + MINUTE));
        assert_eq!(holder.may_wipe(), Some(reason));
    }
}

/// While keeperd says that it is at work it is waited for, and not for ever.
#[test]
fn a_keeperd_at_work_has_ten_minutes() {
    let reason = Reason::Logout;
    let (_, mut holder) = open();
    let now = START + HOUR;
    holder.lock(reason, at(now));
    let ends = now + 10 * MINUTE;
    let mut said = now;
    while said < ends {
        holder.at_work(at(said));
        assert_eq!(holder.state(at(said)), closing(reason, ends));
        assert_eq!(holder.wake_at(at(said)), Some(at(ends.min(said + MINUTE))));
        said += MINUTE - 1;
    }
    assert_eq!(state_at(&mut holder, ends - 1), closing(reason, ends));
    holder.at_work(at(ends));
    assert_eq!(holder.state(at(ends)), State::Shutting { reason });

    // It falls silent in the middle. What else it asks for is no such word.
    let (_, mut holder) = open();
    holder.lock(reason, at(now));
    holder.at_work(at(now + 50 * SECOND));
    let silent = now + 50 * SECOND + MINUTE;
    let asked = holder.key(&KeyName::Database, at(silent - 1));
    assert!(asked.is_ok());
    assert_eq!(state_at(&mut holder, silent), State::Shutting { reason });
}

/// Ahead of the long limit silence means nothing, and after it the word gives
/// no more time.
#[test]
fn being_at_work_does_not_move_the_long_limit() {
    let begins = DEADLINE - 10 * MINUTE;
    let (_, mut holder) = open();
    let expected = closing(Reason::Deadline, DEADLINE);
    assert_eq!(state_at(&mut holder, begins), expected);
    assert_eq!(state_at(&mut holder, DEADLINE - 1), expected);
    holder.at_work(at(DEADLINE - 1));
    let reason = Reason::Deadline;
    assert_eq!(state_at(&mut holder, DEADLINE), State::Shutting { reason });

    let late = DEADLINE + HOUR;
    let (_, mut holder) = open();
    holder.look(at(late));
    holder.at_work(at(late + 30 * SECOND));
    let expected = closing(reason, late + MINUTE);
    assert_eq!(holder.state(at(late + 30 * SECOND)), expected);
    assert_eq!(
        state_at(&mut holder, late + MINUTE),
        State::Shutting { reason }
    );

    // Said while nothing closes, it is no word for later.
    let (_, mut holder) = open();
    let now = START + HOUR;
    holder.at_work(at(now));
    let deadline = at(DEADLINE);
    assert_eq!(holder.state(at(now)), State::Open { deadline });
}

/// keeperd is away while it is installed anew: the key and the limit stay. When
/// everything has to lock, there is nobody to wait for.
#[test]
fn without_keeperd_the_key_stays_and_a_lock_waits_for_nobody() {
    let (_, mut holder) = open();
    let now = START + HOUR;
    holder.hears(false, at(now));
    let deadline = at(DEADLINE);
    assert_eq!(holder.state(at(now)), State::Open { deadline });
    // Ahead of the limit a person may still come.
    let expected = closing(Reason::Deadline, DEADLINE);
    assert_eq!(state_at(&mut holder, DEADLINE - MINUTE), expected);
    holder.look(deadline);
    assert_eq!(holder.may_wipe(), Some(Reason::Deadline));

    for reason in [Reason::Logout, Reason::CutOff] {
        let (_, mut holder) = open();
        holder.hears(false, at(now));
        holder.lock(reason, at(now));
        assert_eq!(holder.may_wipe(), Some(reason));
    }
    // It goes in the middle.
    let (_, mut holder) = open();
    holder.lock(Reason::Logout, at(now));
    assert_eq!(holder.may_wipe(), None);
    holder.hears(false, at(now));
    assert_eq!(holder.may_wipe(), Some(Reason::Logout));
}

#[test]
fn told_to_end_it_asks_nothing_and_waits_half_a_minute() {
    let (_, mut holder) = open();
    let now = START + HOUR;
    holder.stop(at(now));
    let reason = Reason::Stopped;
    assert_eq!(holder.state(at(now)), State::Shutting { reason });
    assert_eq!(holder.wake_at(at(now)), Some(at(now + 30 * SECOND)));
    // Also when it was shutting already, which may take longer.
    let (_, mut holder) = open();
    holder.lock(Reason::ByHand, at(now));
    holder.settled(at(now));
    assert_eq!(holder.wake_at(at(now)), Some(at(now + MINUTE)));
    holder.stop(at(now));
    assert_eq!(holder.wake_at(at(now)), Some(at(now + 30 * SECOND)));
}

#[test]
fn another_key_undoes_nothing() {
    let (_, mut holder) = open();
    let now = START + HOUR;
    holder.lock(Reason::ByHand, at(now));
    let other = Device::new().unlock().hand_over();
    for wrong in [other, RootInHand::take(&mut [0; 32])] {
        let refusal = holder.given_again(&wrong, at(now));
        assert_eq!(refusal, Err(Refusal::KeyRefused));
    }
    let expected = closing(Reason::ByHand, now + 10 * MINUTE);
    assert_eq!(holder.state(at(now)), expected);
}

/// The limit is the policy's in the envelope, not a number of the holder's.
#[test]
fn the_limit_is_the_envelopes() {
    let device = Device::new();
    let mut vault = device.unlock();
    let limits = Limits {
        hard_s: 7_200,
        ..Limits::FIRST
    };
    let mut protection = protection(&device.data);
    protection.set_limits(&mut vault, limits, None).unwrap();
    let mut holder = Holder::new();
    holder.opened(device.unlock(), at(START));
    let deadline = at(START + 2 * HOUR);
    assert_eq!(holder.state(at(START)), State::Open { deadline });
}

/// `Reason::FolderLost` outranks `Deadline`/`ByHand`/`Logout`/`CutOff`, cannot
/// be undone with `given_again`, and `closed_cleanly()` distinguishes clean
/// `closed()` from a crashed or timed-out `keeperd`.
#[test]
fn folder_lost_outranks_other_closings_cannot_be_undone_and_tracks_clean_close() {
    let (device, mut holder) = open();
    let now = START + HOUR;
    holder.lock(Reason::CutOff, at(now));
    holder.lock(Reason::FolderLost, at(now + SECOND));
    assert!(matches!(
        holder.state(at(now + SECOND)),
        State::Closing {
            reason: Reason::FolderLost,
            ..
        }
    ));
    // Weaker reasons cannot downgrade FolderLost.
    holder.lock(Reason::Logout, at(now + 2 * SECOND));
    assert!(matches!(
        holder.state(at(now + 2 * SECOND)),
        State::Closing {
            reason: Reason::FolderLost,
            ..
        }
    ));
    // FolderLost cannot be undone with `given_again` (must lock fully first),
    // but existing keeperd can still derive keys to seal drafts in data_dir.
    assert!(holder
        .key(
            &keeper_vault::KeyName::Sealing(keeper_vault::Purpose::Draft),
            at(now + 2 * SECOND)
        )
        .is_ok());
    let root = device.unlock().hand_over();
    assert_eq!(
        holder.given_again(&root, at(now + 2 * SECOND)),
        Err(Refusal::Shutting)
    );

    // Clean close vs crashed/timed-out keeperd tracking.
    let (_, mut clean) = open();
    clean.lock(Reason::ByHand, at(now));
    clean.settled(at(now + SECOND));
    clean.closed(at(now + 2 * SECOND));
    assert!(clean.closed_cleanly());

    let (_, mut crashed) = open();
    crashed.lock(Reason::ByHand, at(now));
    crashed.hears(false, at(now + SECOND));
    assert_eq!(crashed.may_wipe(), Some(Reason::ByHand));
    assert!(!crashed.closed_cleanly());

    // Never had keeperd attached: still considered clean.
    let mut fresh = Holder::new();
    fresh.opened(Device::new().unlock(), at(START));
    fresh.lock(Reason::ByHand, at(now));
    assert_eq!(fresh.may_wipe(), Some(Reason::ByHand));
    assert!(fresh.closed_cleanly());
}
