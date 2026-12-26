//! Paragraph 33: a process that ends before or after any step, a power cut
//! there, and no space at any write. Whatever is left opens, and goes on.

use super::disk::{Snapshot, Trouble};
use super::{
    by_entry, by_recovery, entry, parts, protected, protected_on, protection, recovery, Simulated,
    World,
};
use crate::PersonKey;
use crate::{
    judge, Envelope, LatchFound, Limits, Platform, Recovery, Source, Standing, Times, Unlocked,
    UtcMs, VaultError, Wish,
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
            // The machine stayed up: the next process sees what was not synced
            // yet and goes on over it. What it says is done has to be kept.
            world.restart();
            check(&world);
            assert!(world.is_kept(), "{step} {trouble:?}");
        }
    }
    assert!(left > 2 * steps);
}

/// Paragraph 76: no latch without its envelope, and none ahead of it.
fn latch_is_not_ahead(ending: &Snapshot) {
    let [envelopes, latches] = ending;
    let Some(latch) = latches.get("latch") else {
        return;
    };
    let envelope = envelopes.get("envelope").unwrap();
    let envelope = Envelope::parse(envelope, Platform::Linux).unwrap();
    // `KLAT`, its version, `B`, and then the sequence.
    let (root, seq) = (&latch[27..43], &latch[51..59]);
    assert_eq!(root, envelope.header().root().0);
    assert!(u64::from_be_bytes(seq.try_into().unwrap()) <= envelope.seq);
}

/// Ends one process at any step, lets the next one unlock and ends that at any
/// step too, and then cuts the power. Whoever was given a key can still open.
fn two_ends_and_a_power_cut(base: &Snapshot, first: Act) {
    let whole = World::of(base);
    first(&mut protection(&whole, Platform::Linux, 70)).unwrap();
    for step in 0..whole.steps() {
        for trouble in [Trouble::Kill, Trouble::NoSpace] {
            let second = |end| {
                let world = World::of(base);
                world.trouble(step, trouble);
                let _ = first(&mut protection(&world, Platform::Linux, 70));
                world.restart();
                world.trouble(end, Trouble::Kill);
                let opened = by_entry(&mut protection(&world, Platform::Linux, 71), 4).is_ok();
                (world, opened)
            };
            let steps = second(usize::MAX).0.steps();
            for end in 0..=steps {
                let (world, opened) = second(end);
                for ending in world.endings() {
                    latch_is_not_ahead(&ending);
                    if opened {
                        let left = World::of(&ending);
                        let again = by_entry(&mut protection(&left, Platform::Linux, 72), 4);
                        assert!(again.is_ok(), "{step} {trouble:?} {end}");
                    }
                }
            }
        }
    }
}

/// The stores are closed with the key that this unlock gives. If a power cut
/// then took the envelope, nothing would open them again.
#[test]
fn no_key_is_given_over_an_envelope_that_a_power_cut_takes() {
    two_ends_and_a_power_cut(&Snapshot::default(), |protection| {
        protection
            .create(&entry(4), &recovery(5), false)
            .map(|_| ())
    });
}

#[test]
fn no_latch_goes_ahead_of_a_changed_envelope() {
    two_ends_and_a_power_cut(&first(), |protection| {
        let mut vault = by_entry(protection, 4)?.vault;
        let limits = Limits {
            idle_s: 600,
            ..Limits::FIRST
        };
        protection.set_limits(&mut vault, limits, None)
    });
}

/// The same process tries again after a sync that failed: the vault takes over
/// what did arrive, and only once that is kept.
#[test]
fn a_change_that_seemed_to_fail_is_kept_when_it_is_taken_over() {
    let limits = Limits {
        idle_s: 600,
        ..Limits::FIRST
    };
    let whole = World::of(&first());
    let mut vault = by_entry(&mut protection(&whole, Platform::Linux, 73), 4)
        .unwrap()
        .vault;
    whole.no_trouble();
    protection(&whole, Platform::Linux, 73)
        .set_limits(&mut vault, limits, None)
        .unwrap();
    let mut taken_over = 0;
    for step in 0..whole.steps() {
        let world = World::of(&first());
        let mut protection = protection(&world, Platform::Linux, 73);
        let mut vault = by_entry(&mut protection, 4).unwrap().vault;
        world.trouble(step, Trouble::NoSpace);
        let failed = protection.set_limits(&mut vault, limits, None).is_err();
        let again = protection.set_limits(&mut vault, limits, None);
        taken_over += usize::from(matches!(again, Err(VaultError::MovedOn)));
        assert_eq!(failed, step < 12, "{step}");
        assert_eq!(vault.policy().limits(), limits);
        protection.mend(&mut vault).unwrap();
        assert!(world.is_kept(), "{step}");
        assert_eq!((vault.seq(), vault.latch_is_due()), (2, false));
    }
    assert_eq!(taken_over, 1);
}

/// What is seen after a failed sync does not count as written while the sync
/// goes on failing, and the vault stays what it was.
#[test]
fn an_envelope_that_cannot_be_kept_is_not_taken_over() {
    let limits = Limits {
        idle_s: 600,
        ..Limits::FIRST
    };
    // The sync of the file, or of the folder that names it.
    for step in [0, 1] {
        let world = World::of(&first());
        let mut protection = protection(&world, Platform::Linux, 73);
        let mut vault = by_entry(&mut protection, 4).unwrap().vault;
        world.trouble(11, Trouble::NoSpace);
        assert!(protection.set_limits(&mut vault, limits, None).is_err());
        assert_ne!(world.snapshot()[0]["envelope"], first()[0]["envelope"]);
        world.trouble(step, Trouble::NoSpace);
        let again = protection.set_limits(&mut vault, limits, None);
        assert!(
            matches!(
                again,
                Err(VaultError::NotKept {
                    file: "envelope",
                    ..
                })
            ),
            "{step}"
        );
        assert_eq!((vault.seq(), vault.policy().limits()), (1, Limits::FIRST));
    }
}

/// Opens what is left, changes something, and opens it again. No unfinished
/// file outlives the change.
fn goes_on(world: &World, platform: Platform, opened: Unlocked, byte: u8) {
    let mut protection = protection(world, platform, 60);
    let mut vault = opened.vault;
    assert!(!vault.latch_is_due());
    // The recovery key opens what was left, before anything is written anew.
    assert!(by_recovery(&mut protection, byte).is_ok());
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
            lock_ms: Some(UtcMs(10)),
            ..Wish::default()
        };
        let times = Times {
            now_ms: UtcMs(20),
            last_unlock_ms: UtcMs(5),
        };
        let verdict = judge(vault.policy(), Some(&wish), times);
        parts(protection.note(&mut vault, &verdict)).2
    };
    at_every_step(&first(), Platform::Linux, act, |world| {
        let opened = by_entry(&mut protection(world, Platform::Linux, 52), 4).unwrap();
        let policy = opened.vault.policy();
        let state = (
            policy.limits().idle_s,
            policy.wish(),
            policy.lock_seen_ms().0,
        );
        assert!([(900, 0, 0), (600, 1, 10)].contains(&state), "{state:?}");
        goes_on(world, Platform::Linux, opened, 5);
    });
}

fn add_entry(protection: &mut Simulated) -> Result<(), VaultError> {
    let mut vault = by_entry(protection, 4)?.vault;
    let again = protection.give_again(&vault, &PersonKey::Entry(&entry(4)))?;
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
        let again = protection.give_again(&vault, &PersonKey::Entry(&entry(6)))?;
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

#[test]
fn while_a_recovery_key_is_added_and_retired_somebody_can_always_open() {
    let add: Act = |protection| {
        let mut vault = by_entry(protection, 4)?.vault;
        let again = protection.give_again(&vault, &PersonKey::Entry(&entry(4)))?;
        protection
            .add_recovery(&mut vault, &recovery(7), again)
            .map(|_| ())
    };
    at_every_step(&first(), Platform::Linux, add, |world| {
        let mut protection = protection(world, Platform::Linux, 74);
        let opened = by_entry(&mut protection, 4).unwrap();
        let doubled = opened.vault.envelope().ways().count() == 3;
        assert_eq!(by_recovery(&mut protection, 7).is_ok(), doubled);
        goes_on(world, Platform::Linux, opened, 5);
    });

    let doubled = World::of(&first());
    add(&mut protection(&doubled, Platform::Linux, 75)).unwrap();
    let retire: Act = |protection| {
        let mut vault = by_recovery(protection, 7)?.vault;
        let (_, old) = vault.envelope().ways().nth(1).unwrap();
        let again = protection.give_again(&vault, &PersonKey::Recovery(&recovery(7)))?;
        protection.retire(&mut vault, old, again)
    };
    at_every_step(&doubled.snapshot(), Platform::Linux, retire, |world| {
        let mut protection = protection(world, Platform::Linux, 76);
        let opened = by_entry(&mut protection, 4).unwrap();
        let doubled = opened.vault.envelope().ways().count() == 3;
        assert_eq!(by_recovery(&mut protection, 5).is_ok(), doubled);
        goes_on(world, Platform::Linux, opened, 7);
    });
}

fn add_hardware(protection: &mut Simulated) -> Result<(), VaultError> {
    let mut vault = by_entry(protection, 4)?.vault;
    let draft = protection.draft_hardware(&vault)?;
    let new = draft.android([1; 12], [2; 32], [3; 16]);
    let again = protection.give_again(&vault, &PersonKey::Entry(&entry(4)))?;
    protection.add_hardware(&mut vault, new, again).map(|_| ())
}

fn retire_older_hardware(protection: &mut Simulated) -> Result<String, VaultError> {
    let mut vault = by_entry(protection, 4)?.vault;
    let (_, slot) = vault.envelope().ways().nth(1).unwrap();
    protection.retire_hardware(&mut vault, slot)
}

/// From none to one, from one to two, and from two back to one.
#[test]
fn while_hardware_is_changed_the_kept_keys_always_open() {
    let mut base = protected_on(Platform::Android).0.snapshot();
    let retire: Act = |protection| retire_older_hardware(protection).map(|_| ());
    for (act, before) in [(add_hardware as Act, 0), (add_hardware, 1), (retire, 2)] {
        at_every_step(&base, Platform::Android, act, |world| {
            let mut protection = protection(world, Platform::Android, 77);
            let opened = by_entry(&mut protection, 4).unwrap();
            let hardware = opened.vault.envelope().aliases().len();
            let after = if before == 2 { 1 } else { before + 1 };
            assert!([before, after].contains(&hardware), "{hardware}");
            goes_on(world, Platform::Android, opened, 5);
        });
        let world = World::of(&base);
        act(&mut protection(
            &world,
            Platform::Android,
            78 + before as u64,
        ))
        .unwrap();
        base = world.snapshot();
    }
}

/// The name of a hardware key is told only when no envelope that a restart
/// could find still needs it.
#[test]
fn hardware_is_told_to_forget_after_the_envelope_forgot() {
    let world = protected_on(Platform::Android).0;
    add_hardware(&mut protection(&world, Platform::Android, 55)).unwrap();
    let base = world.snapshot();
    let whole = World::of(&base);
    retire_older_hardware(&mut protection(&whole, Platform::Android, 56)).unwrap();
    for step in 0..=whole.steps() {
        let world = World::of(&base);
        world.trouble(step, Trouble::Kill);
        let told = retire_older_hardware(&mut protection(&world, Platform::Android, 56)).is_ok();
        for ending in world.endings() {
            let world = World::of(&ending);
            let mut protection = protection(&world, Platform::Android, 57);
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
        let again = protection.give_again(&vault, &PersonKey::Entry(&entry(4)))?;
        let (entry, recovery) = (entry(6), recovery(7));
        let new = protection.next_root(&vault, &entry, &recovery, again)?;
        protection.replace_root(&mut vault, new).map(|_| ())
    };
    let recoveries = std::cell::Cell::new(0);
    at_every_step(&first(), Platform::Linux, act, |world| {
        let mut protection = protection(world, Platform::Linux, 59);
        let new = PersonKey::Entry(&entry(6));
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
                let old = PersonKey::Entry(&entry(4));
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
        let way = PersonKey::Entry(&key);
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
        .recover(Source::Previous, &PersonKey::Entry(&key))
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
                .recover(Source::Present, &PersonKey::Entry(&key))
                .map(|_| ())
        },
    );
}
