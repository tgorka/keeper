//! Paragraph 33: a process that ends before or after any step, a power cut
//! there, and no space at any write. Whatever is left opens, and goes on.

use super::disk::{Snapshot, Trouble};
use super::{
    by_entry, by_recovery, entry, protected, protected_on, protection, recovery, Simulated, World,
};
use crate::secret::WayIn;
use crate::{
    judge, Envelope, LatchFound, Limits, Platform, Recovery, Source, Standing, Times, Unlocked,
    VaultError, Wish,
};

type Act = fn(&mut Simulated) -> Result<(), VaultError>;

/// Runs `act` on `base` to its end, then ends it at every step in every way.
/// `check` sees each disk that can be left, as a new process finds it.
fn at_every_step(base: &Snapshot, platform: Platform, act: Act, check: impl Fn(&World)) {
    let run = |step, trouble| {
        let world = World::of(base);
        world.trouble(step, trouble);
        let result = act(&mut protection(&world, platform, 50));
        (world, result)
    };
    let (world, result) = run(usize::MAX, Trouble::Kill);
    result.unwrap();
    let steps = world.steps();
    assert!(steps >= 6, "{steps}");
    assert!(world.is_kept());
    check(&World::of(&world.snapshot()));

    let mut left = 0;
    for step in 0..steps {
        for trouble in [Trouble::Kill, Trouble::NoSpace] {
            let (world, _) = run(step, trouble);
            let endings = world.endings();
            left += endings.len();
            for ending in endings {
                check(&World::of(&ending));
            }
        }
    }
    assert!(left > 2 * steps);
}

/// Opens what is left, changes something, and opens it again. No unfinished
/// file outlives the change.
fn goes_on(world: &World, platform: Platform, opened: Unlocked, byte: u8) {
    let mut protection = protection(world, platform, 60);
    let mut vault = opened.vault;
    assert!(!vault.latch_is_due());
    let limits = Limits {
        idle_s: 60,
        hard_s: 3_600,
    };
    protection.set_limits(&mut vault, limits, None).unwrap();
    for folder in world.snapshot() {
        assert!(folder.keys().all(|name| !name.ends_with(".new")));
    }
    let again = by_recovery(&mut protection, byte).unwrap();
    assert_eq!(again.latch, LatchFound::Fitting);
    assert_eq!(again.vault.policy().limits(), limits);
}

#[test]
fn a_first_protection_is_there_or_not() {
    let act: Act = |protection| {
        protection
            .create(&entry(4), &recovery(5), false)
            .map(|_| ())
    };
    at_every_step(&Snapshot::default(), Platform::Linux, act, |world| {
        let mut protection = protection(world, Platform::Linux, 51);
        let opened = match protection.standing(false).unwrap() {
            Standing::Never => protection.create(&entry(4), &recovery(5), false).unwrap(),
            Standing::Protected => by_entry(&mut protection, 4).unwrap(),
            Standing::Recovery => panic!("an honest end is not a loss"),
        };
        goes_on(world, Platform::Linux, opened, 5);
    });
}

fn first() -> Snapshot {
    protected().0.snapshot()
}

#[test]
fn a_changed_policy_is_the_old_one_or_the_new_one() {
    let act: Act = |protection| {
        let mut vault = by_entry(protection, 4)?.vault;
        let wish = Wish {
            rev: 1,
            idle_s: Some(600),
            lock_ms: Some(10),
            ..Wish::default()
        };
        let times = Times {
            now_ms: 20,
            last_unlock_ms: 5,
        };
        let verdict = judge(vault.policy(), Some(&wish), times);
        protection.note(&mut vault, &verdict).written
    };
    at_every_step(&first(), Platform::Linux, act, |world| {
        let opened = by_entry(&mut protection(world, Platform::Linux, 52), 4).unwrap();
        let policy = opened.vault.policy();
        let state = (policy.limits().idle_s, policy.wish(), policy.lock_seen_ms());
        assert!([(900, 0, 0), (600, 1, 10)].contains(&state), "{state:?}");
        goes_on(world, Platform::Linux, opened, 5);
    });
}

fn add_entry(protection: &mut Simulated) -> Result<(), VaultError> {
    let mut vault = by_entry(protection, 4)?.vault;
    let again = protection.give_again(&vault, &WayIn::Entry(&entry(4)))?;
    protection
        .add_entry(&mut vault, &entry(6), again)
        .map(|_| ())
}

#[test]
fn while_a_way_in_is_added_somebody_can_always_open() {
    at_every_step(&first(), Platform::Linux, add_entry, |world| {
        let mut protection = protection(world, Platform::Linux, 53);
        let opened = by_entry(&mut protection, 4).unwrap();
        let doubled = opened.vault.envelope().ways().count() == 3;
        assert_eq!(by_entry(&mut protection, 6).is_ok(), doubled);
        goes_on(world, Platform::Linux, opened, 5);
    });
}

#[test]
fn while_a_way_in_is_retired_somebody_can_always_open() {
    let world = World::of(&first());
    add_entry(&mut protection(&world, Platform::Linux, 54)).unwrap();
    let retire: Act = |protection| {
        let mut vault = by_entry(protection, 6)?.vault;
        let (_, old) = vault.envelope().ways().next().unwrap();
        let again = protection.give_again(&vault, &WayIn::Entry(&entry(6)))?;
        protection.retire(&mut vault, old, again)
    };
    at_every_step(&world.snapshot(), Platform::Linux, retire, |world| {
        let mut protection = protection(world, Platform::Linux, 55);
        let opened = by_entry(&mut protection, 6).unwrap();
        let doubled = opened.vault.envelope().ways().count() == 3;
        assert_eq!(by_entry(&mut protection, 4).is_ok(), doubled);
        goes_on(world, Platform::Linux, opened, 5);
    });
}

/// The name of a hardware key is told only when no envelope that a restart
/// could find still needs it, or its loss would not matter: the other ways in
/// open every one.
#[test]
fn hardware_is_told_to_forget_after_the_envelope_forgot() {
    let (world, mut protection, unlocked) = protected_on(Platform::Android);
    let mut vault = unlocked.vault;
    let draft = protection.draft_hardware(&vault).unwrap();
    let again = protection
        .give_again(&vault, &WayIn::Entry(&entry(4)))
        .unwrap();
    let new = draft.android([1; 12], [2; 32], [3; 16]);
    protection.add_hardware(&mut vault, new, again).unwrap();
    let base = world.snapshot();

    let retire = |protection: &mut Simulated| {
        let mut vault = by_entry(protection, 4)?.vault;
        let (_, slot) = vault.envelope().ways().nth(1).unwrap();
        protection.retire_hardware(&mut vault, slot)
    };
    let whole = World::of(&base);
    retire(&mut super::protection(&whole, Platform::Android, 56)).unwrap();
    for step in 0..=whole.steps() {
        let world = World::of(&base);
        world.trouble(step, Trouble::Kill);
        let told = retire(&mut super::protection(&world, Platform::Android, 56)).is_ok();
        for ending in world.endings() {
            let world = World::of(&ending);
            let mut protection = super::protection(&world, Platform::Android, 57);
            let opened = by_entry(&mut protection, 4).unwrap();
            if told {
                assert!(opened.vault.envelope().aliases().is_empty(), "{step}");
            }
        }
    }
}

#[test]
fn a_latch_is_mended_whole_or_again() {
    let world = World::of(&first());
    world.take_away(1, "latch");
    let act: Act = |protection| by_entry(protection, 4).map(|_| ());
    at_every_step(&world.snapshot(), Platform::Linux, act, |world| {
        let opened = by_entry(&mut protection(world, Platform::Linux, 58), 4).unwrap();
        goes_on(world, Platform::Linux, opened, 5);
    });
}

/// Between envelope and latch of a new root the latch still names the old one.
/// That is the one honest end that asks for a recovery; the present envelope
/// is there and the new keys open it.
#[test]
fn a_replaced_root_opens_with_the_old_keys_or_the_new_ones() {
    let act: Act = |protection| {
        let mut vault = by_entry(protection, 4)?.vault;
        let again = protection.give_again(&vault, &WayIn::Entry(&entry(4)))?;
        let (entry, recovery) = (entry(6), recovery(7));
        let new = protection.next_root(&vault, &entry, &recovery, again)?;
        protection.replace_root(&mut vault, new).map(|_| ())
    };
    let recoveries = std::cell::Cell::new(0);
    at_every_step(&first(), Platform::Linux, act, |world| {
        let mut protection = protection(world, Platform::Linux, 59);
        let new = WayIn::Entry(&entry(6));
        match protection.unlock(&new) {
            Ok(opened) => goes_on(world, Platform::Linux, opened, 7),
            Err(VaultError::KeyRefused) => {
                let opened = by_entry(&mut protection, 4).unwrap();
                goes_on(world, Platform::Linux, opened, 5);
            }
            Err(VaultError::Recovery(Recovery::LatchDiffers)) => {
                recoveries.set(recoveries.get() + 1);
                // Paragraph 71: before anybody gives a key, a journal can see
                // that the envelope is of the root it names and not of the old.
                let stands = *protection.envelope().unwrap().header();
                let old = Envelope::parse(&first()[0]["envelope"], Platform::Linux).unwrap();
                assert_ne!(stands.root(), old.header().root());
                assert_eq!(stands.generation(), old.header().generation() + 1);
                // Never back to the old root by this way.
                let old = WayIn::Entry(&entry(4));
                let back = protection.recover(Source::Previous, &old);
                assert!(matches!(
                    super::refused(back),
                    VaultError::EarlierRoot | VaultError::Recovery(Recovery::EnvelopeMissing)
                ));
                let opened = protection.recover(Source::Present, &new).unwrap();
                goes_on(world, Platform::Linux, opened, 7);
            }
            Err(other) => panic!("{other}"),
        }
    });
    assert!(recoveries.get() > 0);
}

/// A recovery that is ended goes on where it was: some envelope opens, by
/// itself or in a recovery again.
fn an_ended_recovery_can_be_done_again(spoil: impl Fn(&World, &[u8]), act: Act) {
    let (world, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let oldest = world.snapshot()[0]["envelope"].clone();
    for idle_s in [800, 700] {
        let limits = Limits {
            idle_s,
            ..Limits::FIRST
        };
        protection.set_limits(&mut vault, limits, None).unwrap();
    }
    spoil(&world, &oldest);
    at_every_step(&world.snapshot(), Platform::Linux, act, |world| {
        let mut protection = super::protection(world, Platform::Linux, 61);
        let key = entry(4);
        let way = WayIn::Entry(&key);
        let opened = protection
            .unlock(&way)
            .or_else(|_| protection.recover(Source::Present, &way))
            .or_else(|_| protection.recover(Source::Previous, &way))
            .unwrap();
        goes_on(world, Platform::Linux, opened, 5);
    });
}

fn from_previous(protection: &mut Simulated) -> Result<(), VaultError> {
    let key = entry(4);
    protection
        .recover(Source::Previous, &WayIn::Entry(&key))
        .map(|_| ())
}

#[test]
fn a_recovery_of_a_lost_envelope_ends_anywhere() {
    an_ended_recovery_can_be_done_again(|world, _| world.take_away(0, "envelope"), from_previous);
}

#[test]
fn a_recovery_of_a_damaged_envelope_ends_anywhere() {
    an_ended_recovery_can_be_done_again(
        |world, _| world.put(0, "envelope", b"KENV"),
        from_previous,
    );
}

#[test]
fn a_recovery_of_an_older_envelope_ends_anywhere() {
    an_ended_recovery_can_be_done_again(
        |world, oldest| world.put(0, "envelope", oldest),
        |protection| {
            let key = entry(4);
            protection
                .recover(Source::Present, &WayIn::Entry(&key))
                .map(|_| ())
        },
    );
}
