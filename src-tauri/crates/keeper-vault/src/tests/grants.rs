use super::{entry, protected_on};
use crate::envelope::SlotId;
use crate::policy::Policy;
use crate::PersonKey;
use crate::{BootId, BootNs, Grant, GrantKey, GrantMac, Moment, NoGrant, Platform};

const HOUR_NS: u64 = 3_600_000_000_000;

fn at(now_ns: u64) -> Moment {
    Moment {
        boot: BootId([8; 16]),
        now: BootNs(now_ns),
    }
}

#[test]
fn a_grant_is_given_for_hardware_that_there_is() {
    let (_, mut protection, unlocked) = protected_on(Platform::Android);
    let mut vault = unlocked.vault;
    assert_eq!(Grant::issue(unlocked.presence, &vault, at(5)), Err(NoGrant));

    let mut newest = None;
    for mark in [1, 2] {
        let draft = protection.draft_hardware(&vault).unwrap();
        let again = protection
            .give_again(&vault, &PersonKey::Entry(&entry(4)))
            .unwrap();
        let new = draft.android([mark; 12], [2; 32], [3; 16]);
        newest = Some(protection.add_hardware(&mut vault, new, again).unwrap());
    }
    let presence = super::by_entry(&mut protection, 4).unwrap().presence;
    let grant = Grant::issue(presence, &vault, at(5)).unwrap();
    assert_eq!(Some(grant.slot), newest);
    assert_eq!(grant.deadline_ns, 5 + 72 * HOUR_NS);

    // The unlock of another root gives nothing here.
    let world = super::World::default();
    let mut other = super::protection(&world, Platform::Android, 99);
    let foreign = other
        .create(&entry(4), &super::recovery(5), false)
        .unwrap()
        .presence;
    assert_eq!(Grant::issue(foreign, &vault, at(5)), Err(NoGrant));

    // A deadline past the end of the clock is none.
    let presence = super::by_entry(&mut protection, 4).unwrap().presence;
    assert_eq!(Grant::issue(presence, &vault, at(u64::MAX)), Err(NoGrant));
}

/// Paragraphs 22 and 51.
#[test]
fn a_grant_holds_in_its_boot_from_its_unlock_until_its_deadline() {
    let grant = Grant {
        boot: [8; 16],
        slot: SlotId([2; 16]),
        issued_ns: 100,
        deadline_ns: 200,
    };
    for (now, holds) in [
        (0, false),
        (99, false),
        (100, true),
        (199, true),
        (200, false),
    ] {
        assert_eq!(grant.holds(at(now)).is_ok(), holds, "{now}");
    }
    assert!(grant.holds(at(u64::MAX)).is_err());
    let other_boot = Moment {
        boot: BootId([9; 16]),
        now: BootNs(150),
    };
    assert!(grant.holds(other_boot).is_err());
    let never = Grant {
        deadline_ns: 100,
        ..grant
    };
    assert!(never.holds(at(100)).is_err());
}

#[test]
fn a_shorter_limit_counts_from_the_same_unlock_and_never_lengthens() {
    let grant = Grant {
        boot: [8; 16],
        slot: SlotId([2; 16]),
        issued_ns: 100,
        deadline_ns: 100 + 24 * HOUR_NS,
    };
    let limited = |hard_s| {
        let mut policy = Policy::FIRST;
        policy.limits.hard_s = hard_s;
        policy
    };
    let tightened = grant.tightened(&limited(3_600));
    assert_eq!(tightened.deadline_ns, 100 + HOUR_NS);
    assert_eq!(grant.tightened(&limited(604_800)), grant);
    let late = Grant {
        issued_ns: u64::MAX - 1,
        deadline_ns: u64::MAX,
        ..grant
    };
    assert_eq!(late.tightened(&limited(3_600)), late);
}

/// Hardware that cannot answer is a missing grant, not an open door.
#[test]
fn hardware_that_fails_gives_no_grant() {
    struct Broken;
    impl GrantMac for Broken {
        fn mac(&self, _: &[u8]) -> Result<[u8; 32], NoGrant> {
            Err(NoGrant)
        }
    }
    let grant = Grant {
        boot: [8; 16],
        slot: SlotId([2; 16]),
        issued_ns: 100,
        deadline_ns: 200,
    };
    let bytes = grant.seal(&GrantKey::new(&[1; 32])).unwrap();
    assert_eq!(Grant::read(&bytes, &Broken), Err(NoGrant));
    assert_eq!(grant.seal(&Broken), Err(NoGrant));
}
