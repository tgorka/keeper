use super::Dice;
use crate::policy::{judge, BootNs, Limits, Policy, Times, UtcMs, Wish};

const HOUR_MS: u64 = 3_600_000;
const NOW_MS: u64 = 100 * HOUR_MS;
const UNLOCK_MS: u64 = 90 * HOUR_MS;
const NOW: Times = Times {
    now_ms: UtcMs(NOW_MS),
    last_unlock_ms: UtcMs(UNLOCK_MS),
};

fn wish(rev: u64) -> Wish {
    Wish {
        rev,
        ..Wish::default()
    }
}

#[test]
fn a_first_policy_is_fifteen_minutes_and_three_days() {
    let first = Policy::FIRST;
    assert_eq!(first.rev(), 1);
    assert_eq!((first.limits.idle_s, first.limits.hard_s), (900, 259_200));
    assert_eq!((first.enrolment(), first.cut()), (None, None));
    assert!(Policy::parse(&first.bytes()) == Ok(first));
}

#[test]
fn a_tighter_limit_acts_at_once_and_a_looser_one_asks() {
    let wish = Wish {
        idle_s: Some(3_600),
        hard_s: Some(3_600),
        ..wish(1)
    };
    let verdict = judge(&Policy::FIRST, Some(&wish), NOW);
    let next = *verdict.next().unwrap();
    assert_eq!((next.rev, next.wish), (2, 1));
    assert_eq!((next.limits.idle_s, next.limits.hard_s), (900, 3_600));
    assert!(!verdict.locks());

    let question = verdict.question().unwrap();
    assert_eq!(question.from(), next.limits);
    assert_eq!((question.to().idle_s, question.to().hard_s), (3_600, 3_600));
    assert!(question.stands(&next));
    assert!(!question.stands(&Policy::FIRST));
}

/// Paragraph 65: an answer, a change of the policy or a new valid wish ends a
/// question; a deleted or invalid wish does not.
#[test]
fn a_question_ends_with_its_policy_or_its_wish() {
    let looser = Wish {
        idle_s: Some(1_200),
        ..wish(1)
    };
    let verdict = judge(&Policy::FIRST, Some(&looser), NOW);
    let (policy, question) = (*verdict.next().unwrap(), verdict.question().unwrap());

    let invalid = Wish {
        idle_s: Some(1),
        ..wish(2)
    };
    for silent in [None, Some(&invalid), Some(&looser)] {
        assert!(judge(&policy, silent, NOW).next().is_none());
    }
    assert!(question.stands(&policy));

    let newer = judge(&policy, Some(&wish(2)), NOW);
    assert!(!question.stands(newer.next().unwrap()));
    assert!(newer.question().is_none());
    let mut changed = policy.raised().unwrap();
    changed.limits.hard_s = 7_200;
    assert!(!question.stands(&changed));
}

#[test]
fn a_bad_deleted_older_or_repeated_wish_changes_nothing() {
    let mut policy = Policy::FIRST;
    policy.wish = 5;
    let tight = |rev| Wish {
        idle_s: Some(60),
        lock_ms: Some(NOW.now_ms),
        ..wish(rev)
    };
    let nothing = |wish: Option<&Wish>| {
        let verdict = judge(&policy, wish, NOW);
        assert!(verdict.next().is_none(), "{wish:?}");
        assert!(!verdict.locks() && verdict.question().is_none());
    };
    nothing(None);
    for old in [0, 1, 4, 5] {
        nothing(Some(&tight(old)));
    }
    for idle in [0, 59, 3_601, u32::MAX] {
        nothing(Some(&Wish {
            idle_s: Some(idle),
            ..tight(6)
        }));
    }
    for hard in [0, 3_599, 604_801, u32::MAX] {
        nothing(Some(&Wish {
            hard_s: Some(hard),
            ..tight(6)
        }));
    }
    assert!(judge(&policy, Some(&tight(6)), NOW).locks());
}

/// Paragraphs 18, 46, 64 and 68.
#[test]
fn a_lock_acts_once_and_not_from_further_ahead_than_clocks_differ() {
    let lock = |at| Wish {
        lock_ms: Some(UtcMs(at)),
        idle_s: Some(600),
        ..wish(1)
    };
    let latest = NOW_MS + 300_000;
    let cases = [
        (UNLOCK_MS - 1, false),
        (UNLOCK_MS, false),
        (UNLOCK_MS + 1, true),
        (NOW_MS, true),
        (latest, true),
        (latest + 1, false),
        (u64::MAX, false),
    ];
    for (at, locks) in cases {
        let verdict = judge(&Policy::FIRST, Some(&lock(at)), NOW);
        assert_eq!(verdict.locks(), locks, "{at}");
        let next = verdict.next().unwrap();
        // Seen, unless it is too far ahead; the other fields count in any case.
        assert_eq!(next.lock_seen_ms, if at > latest { 0 } else { at });
        assert_eq!((next.limits.idle_s, next.wish), (600, 1));

        // The wish is spent: it does not act when its time has come.
        let later = Times {
            now_ms: UtcMs(at),
            last_unlock_ms: UtcMs(0),
        };
        assert!(judge(next, Some(&lock(at)), later).next().is_none());
        if at <= latest {
            let again = Wish { rev: 2, ..lock(at) };
            assert!(!judge(next, Some(&again), later).locks(), "{at}");
        }
    }
}

/// Paragraph 67: from a wish of the greatest revision no honest one could go on.
#[test]
fn a_wish_does_not_run_ahead_of_all_that_could_follow() {
    let mut policy = Policy::FIRST;
    policy.wish = 5;
    let tight = |rev| Wish {
        idle_s: Some(60),
        lock_ms: Some(NOW.now_ms),
        ..wish(rev)
    };
    for (rev, counts) in [
        (6, true),
        (1_000_005, true),
        (1_000_006, false),
        (u64::MAX - 1, false),
        (u64::MAX, false),
    ] {
        let verdict = judge(&policy, Some(&tight(rev)), NOW);
        assert_eq!(verdict.next().is_some(), counts, "{rev}");
        assert_eq!(verdict.locks(), counts, "{rev}");
        assert!(verdict.question().is_none());
    }
    // At the end of the numbers no wish counts, and nothing overflows.
    policy.wish = u64::MAX;
    for rev in [0, 1, u64::MAX] {
        assert!(judge(&policy, Some(&tight(rev)), NOW).next().is_none());
    }
}

/// After a hostile wish of either kind an honest lock still works, and also
/// after all of them in a row.
#[test]
fn no_hostile_wish_switches_the_lock_off() {
    let far = |last, lock_ms| Wish {
        lock_ms: Some(UtcMs(lock_ms)),
        ..wish(last + 1)
    };
    let hostile = |last: u64| {
        [
            wish(u64::MAX),
            wish(last + 1_000_000),
            wish(last + 1_000_001),
            far(last, u64::MAX),
            far(last, NOW_MS + 300_001),
        ]
    };
    let honest_locks = |policy: &Policy| {
        let honest = Wish {
            rev: policy.wish + 1,
            lock_ms: Some(NOW.now_ms),
            ..Wish::default()
        };
        judge(policy, Some(&honest), NOW).locks()
    };
    let after = |policy: &Policy, wish: &Wish| {
        let verdict = judge(policy, Some(wish), NOW);
        assert!(!verdict.locks(), "{wish:?}");
        verdict.next().copied().unwrap_or(*policy)
    };
    let mut policy = Policy::FIRST;
    for at in 0..hostile(0).len() {
        let alone = after(&Policy::FIRST, &hostile(0)[at]);
        assert!(honest_locks(&alone), "{at}");
        policy = after(&policy, &hostile(policy.wish)[at]);
        assert!(honest_locks(&policy), "{at}");
    }
    assert_eq!(policy.wish, 1_000_002);
}

#[test]
fn at_the_limit_of_its_count_a_policy_does_not_change() {
    let mut policy = Policy::FIRST;
    policy.rev = u64::MAX - 1;
    let verdict = judge(&policy, Some(&wish(1)), NOW);
    assert!(verdict.next().is_none());
}

/// Wishes in any order, again, deleted and forged, over a clock that also goes
/// back: no limit ever becomes looser, no lock comes twice, and nothing but
/// the table's fields changes.
#[test]
fn no_run_of_wishes_loosens_anything_or_locks_twice() {
    for seed in 0..400 {
        let mut dice = Dice(seed);
        let mut policy = Policy::FIRST;
        policy.enrolment = [7; 16];
        policy.cut = 3;
        let (mut now_ms, mut last_unlock_ms) = (HOUR_MS, 0);
        let mut locked_at = Vec::new();
        let mut latest_ms = now_ms;
        for _ in 0..200 {
            match dice.below(8) {
                0 => last_unlock_ms = now_ms,
                1 => now_ms = now_ms.saturating_sub(dice.next() % HOUR_MS),
                _ => now_ms += dice.next() % 60_000,
            }
            latest_ms = latest_ms.max(now_ms);
            let idle = [0, 59, 60, 600, 900, 901, 3_600, 3_601, u32::MAX];
            let hard = [0, 3_599, 3_600, 86_400, 259_200, 604_800, 604_801];
            let moment = [
                0,
                now_ms,
                now_ms - now_ms.min(5),
                now_ms + 299_000,
                u64::MAX,
            ];
            let forged = Wish {
                rev: dice.pick(&[
                    0,
                    policy.wish,
                    policy.wish + 1,
                    policy.wish + 1 + dice.0 % 2_000_000,
                    u64::MAX,
                ]),
                idle_s: (dice.below(2) == 0).then(|| dice.pick(&idle)),
                hard_s: (dice.below(2) == 0).then(|| dice.pick(&hard)),
                lock_ms: (dice.below(2) == 0).then(|| UtcMs(dice.pick(&moment))),
            };
            let wish = (dice.below(10) > 0).then_some(&forged);
            let times = Times {
                now_ms: UtcMs(now_ms),
                last_unlock_ms: UtcMs(last_unlock_ms),
            };
            let verdict = judge(&policy, wish, times);
            assert_eq!(verdict, judge(&policy, wish, times));
            let Some(next) = verdict.next().copied() else {
                assert!(!verdict.locks() && verdict.question().is_none());
                continue;
            };
            assert!(!next.limits.looser_than(policy.limits), "seed {seed}");
            assert_eq!(next.rev, policy.rev + 1, "seed {seed}");
            assert!(next.wish > policy.wish, "seed {seed}");
            assert!(next.lock_seen_ms >= policy.lock_seen_ms, "seed {seed}");
            assert_eq!((next.enrolment, next.cut), (policy.enrolment, policy.cut));
            assert_eq!(Policy::parse(&next.bytes()), Ok(next), "seed {seed}");
            if verdict.locks() {
                let at = forged.lock_ms.unwrap();
                assert!(locked_at.iter().all(|before| *before < at), "seed {seed}");
                locked_at.push(at);
            }
            if let Some(question) = verdict.question() {
                assert!(question.to().looser_than(next.limits), "seed {seed}");
                assert!(question.to().in_bounds(), "seed {seed}");
            }
            policy = next;

            // Whatever came before, whoever may write a wish can still lock:
            // no request is noted that is further ahead than clocks differ.
            assert!(policy.lock_seen_ms <= latest_ms + 300_000, "seed {seed}");
            let honest = Wish {
                rev: policy.wish + 1,
                lock_ms: Some(UtcMs(latest_ms + 300_001)),
                ..Wish::default()
            };
            let then = Times {
                now_ms: UtcMs(latest_ms + 300_001),
                last_unlock_ms: UtcMs(latest_ms),
            };
            assert!(judge(&policy, Some(&honest), then).locks(), "seed {seed}");
        }
    }
}

/// Paragraph 47.
#[test]
fn the_long_limit_ends_at_its_moment_and_when_a_clock_went_back() {
    let mut policy = Policy::FIRST;
    policy.limits = Limits {
        idle_s: 60,
        hard_s: 3_600,
    };
    let hour_ns = 3_600_000_000_000;
    let deadline = policy.deadline(BootNs(5));
    assert_eq!(deadline, Some(BootNs(5 + hour_ns)));
    let is_over = |unlock, now| policy.is_over(BootNs(unlock), BootNs(now));
    assert!(!is_over(5, 5));
    assert!(!is_over(5, 4 + hour_ns));
    assert!(is_over(5, 5 + hour_ns));
    assert!(is_over(5, 4));
    assert!(is_over(u64::MAX, u64::MAX));
}
