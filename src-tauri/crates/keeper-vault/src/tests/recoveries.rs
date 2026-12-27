//! Paragraph 32 and AD-9: an older envelope, a lost one, a lost latch, both,
//! and a MAC that is wrong although the slot is right.

use super::{
    by_entry, by_recovery, entry, protected, protection, recovery, refused, Simulated, World,
};
use crate::PersonKey;
use crate::{
    LatchFound, Limits, Platform, Recovery, Source, Standing, Unlocked, Vault, VaultError,
};

/// Three envelopes were written: 900, 800 and 700 seconds.
struct Written {
    world: World,
    protection: Simulated,
    vault: Vault,
    envelopes: Vec<Vec<u8>>,
}

fn written() -> Written {
    let (world, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let mut envelopes = vec![vault.envelope().bytes().to_vec()];
    for idle_s in [800, 700] {
        let limits = Limits {
            idle_s,
            ..Limits::FIRST
        };
        protection.set_limits(&mut vault, limits, None).unwrap();
        envelopes.push(vault.envelope().bytes().to_vec());
    }
    Written {
        world,
        protection,
        vault,
        envelopes,
    }
}

fn why(protection: &mut Simulated) -> Recovery {
    match refused(by_entry(protection, 4)) {
        VaultError::Recovery(why) => why,
        other => panic!("{other}"),
    }
}

fn recover(protection: &mut Simulated, source: Source) -> Result<Unlocked, VaultError> {
    protection.recover(source, &PersonKey::Entry(&entry(4)))
}

#[test]
fn an_older_envelope_calls_for_recovery_and_counts_on() {
    let mut on = written();
    assert_eq!(on.world.snapshot()[0]["envelope.previous"], on.envelopes[1]);
    on.world.put(0, "envelope", &on.envelopes[0]);
    let before = on.world.snapshot();
    assert_eq!(why(&mut on.protection), Recovery::EnvelopeOlder);
    assert_eq!(on.world.snapshot(), before);

    let opened = recover(&mut on.protection, Source::Present).unwrap().vault;
    // Above the latch, which had seen the third.
    assert_eq!(opened.seq(), 4);
    assert_eq!(opened.policy().limits().idle_s, 900);
    let opened = by_entry(&mut on.protection, 4).unwrap();
    assert_eq!(opened.latch, LatchFound::Fitting);
}

/// The previous envelope is newer than an old one that was put back.
#[test]
fn the_newer_of_present_and_previous_can_be_chosen() {
    let mut on = written();
    on.world.put(0, "envelope", &on.envelopes[0]);
    let opened = recover(&mut on.protection, Source::Previous).unwrap().vault;
    assert_eq!((opened.seq(), opened.policy().limits().idle_s), (4, 800));
    // The one that stood is kept as the previous.
    assert_eq!(on.world.snapshot()[0]["envelope.previous"], on.envelopes[0]);
}

#[test]
fn a_lost_envelope_is_never_taken_for_no_protection() {
    let mut on = written();
    on.world.take_away(0, "envelope");
    assert_eq!(on.protection.standing(false).unwrap(), Standing::Recovery);
    assert_eq!(why(&mut on.protection), Recovery::EnvelopeMissing);
    assert!(matches!(
        refused(on.protection.create(&entry(6), &recovery(7), false)),
        VaultError::AlreadyProtected
    ));
    assert!(matches!(
        refused(recover(&mut on.protection, Source::Present)),
        VaultError::Recovery(Recovery::EnvelopeMissing)
    ));
    let opened = recover(&mut on.protection, Source::Previous).unwrap().vault;
    assert_eq!((opened.seq(), opened.policy().limits().idle_s), (4, 800));
    assert_eq!(
        opened.database_key().unwrap().raw(),
        on.vault.database_key().unwrap().raw()
    );
}

#[test]
fn everything_lost_but_the_bundle_comes_back_from_it() {
    for latch in [true, false] {
        let mut on = written();
        on.world.take_away(0, "envelope");
        on.world.take_away(0, "envelope.previous");
        if !latch {
            on.world.take_away(1, "latch");
            on.world.take_away(1, "latch.previous");
        }
        if latch {
            assert_eq!(why(&mut on.protection), Recovery::EnvelopeMissing);
        } else {
            // The caller alone sees the stores then (paragraph 48).
            assert_eq!(on.protection.standing(true).unwrap(), Standing::Recovery);
        }
        let bundle = on.envelopes[1].clone();
        let opened = recover(&mut on.protection, Source::Given(&bundle));
        let seq = opened.unwrap().vault.seq();
        assert_eq!(seq, if latch { 4 } else { 3 });
        assert!(by_recovery(&mut on.protection, 5).is_ok());
    }
}

#[test]
fn a_wrong_mac_under_a_right_slot_repairs_nothing() {
    let mut on = written();
    let mut turned = on.envelopes[2].clone();
    // The idle limit in the policy: no slot covers it, the MAC does.
    let at = turned.len() - 32 - 56 + 8 + 3;
    turned[at] ^= 1;
    on.world.put(0, "envelope", &turned);
    let before = on.world.snapshot();
    let envelope = on.protection.envelope().unwrap();
    assert!(envelope.open(&PersonKey::Entry(&entry(4))).is_some());

    assert_eq!(why(&mut on.protection), Recovery::EnvelopeDamaged);
    assert!(matches!(
        refused(recover(&mut on.protection, Source::Present)),
        VaultError::Recovery(Recovery::EnvelopeDamaged)
    ));
    let limits = Limits {
        idle_s: 60,
        hard_s: 3_600,
    };
    assert!(matches!(
        refused(on.protection.set_limits(&mut on.vault, limits, None)),
        VaultError::Recovery(Recovery::EnvelopeDamaged)
    ));
    assert_eq!(on.world.snapshot(), before);

    let opened = recover(&mut on.protection, Source::Previous).unwrap().vault;
    assert_eq!((opened.seq(), opened.policy().limits().idle_s), (4, 800));
    // The damaged one did not push the previous one out.
    assert_eq!(on.world.snapshot()[0]["envelope.previous"], on.envelopes[1]);
}

/// A recovery is not a way around a healthy envelope: not with an earlier one,
/// not with a key that was retired since.
#[test]
fn nothing_is_recovered_while_the_envelope_stands() {
    let mut on = written();
    let again = on
        .protection
        .give_again(&on.vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    on.protection
        .add_entry(&mut on.vault, &entry(6), again)
        .unwrap();
    let (_, old) = on.vault.envelope().ways().next().unwrap();
    let again = on
        .protection
        .give_again(&on.vault, &PersonKey::Entry(&entry(6)))
        .unwrap();
    on.protection.retire(&mut on.vault, old, again).unwrap();
    let before = on.world.snapshot();
    let bundle = on.envelopes[2].clone();

    let retired = PersonKey::Entry(&entry(4));
    let present = PersonKey::Recovery(&recovery(5));
    for source in [Source::Previous, Source::Given(&bundle)] {
        for way in [&retired, &present] {
            let refusal = refused(on.protection.recover(source, way));
            assert!(matches!(refusal, VaultError::NothingToRecover));
        }
    }
    let refusal = refused(on.protection.recover(Source::Present, &present));
    assert!(matches!(refusal, VaultError::NothingToRecover));
    let refusal = refused(on.protection.recover(Source::Present, &retired));
    assert!(matches!(refusal, VaultError::KeyRefused));

    // A missing latch alone is mended by an unlock and is no reason either.
    on.world.take_away(1, "latch");
    let refusal = refused(on.protection.recover(Source::Present, &present));
    assert!(matches!(refusal, VaultError::NothingToRecover));
    on.world.put(1, "latch", &before[1]["latch"]);
    assert_eq!(on.world.snapshot(), before);
}

/// Another installation's envelope, latch or bundle does not come in unseen.
#[test]
fn what_belongs_to_another_installation_is_refused() {
    let foreign = {
        let world = World::default();
        let mut other = protection(&world, Platform::Linux, 77);
        other.create(&entry(4), &recovery(5), false).unwrap();
        world.snapshot()
    };
    let mut on = written();
    let whole = on.world.snapshot();

    on.world.put(1, "latch", &foreign[1]["latch"]);
    assert_eq!(why(&mut on.protection), Recovery::LatchDiffers);
    let opened = recover(&mut on.protection, Source::Present).unwrap();
    assert_eq!(opened.vault.seq(), 4);

    let on_world = |snapshot| {
        let world = World::of(snapshot);
        let protection = protection(&world, Platform::Linux, 78);
        (world, protection)
    };
    let (world, mut protection) = on_world(&whole);
    world.put(0, "envelope", &foreign[0]["envelope"]);
    assert_eq!(why(&mut protection), Recovery::LatchDiffers);
    // The latch proves whose folder this is, so the previous one may come back.
    assert_eq!(
        recover(&mut protection, Source::Previous)
            .unwrap()
            .vault
            .seq(),
        4
    );

    // A bundle of another device: the latch or the envelope here names this one.
    let bundle = Source::Given(&foreign[0]["envelope"]);
    let (world, mut protection) = on_world(&whole);
    let refusal = refused(recover(&mut protection, bundle));
    assert!(matches!(refusal, VaultError::OtherDevice));
    world.take_away(1, "latch");
    let refusal = refused(recover(&mut protection, bundle));
    assert!(matches!(refusal, VaultError::NothingToRecover));
    world.put(1, "latch", &whole[1]["latch"]);
    assert_eq!(world.snapshot(), whole);
}

/// A recovery does not go back to a root that was given up.
#[test]
fn an_earlier_root_does_not_come_back() {
    let mut on = written();
    let again = on
        .protection
        .give_again(&on.vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    let (new_entry, new_recovery) = (entry(6), recovery(7));
    let new = on
        .protection
        .next_root(&on.vault, &new_entry, &new_recovery, again)
        .unwrap();
    on.protection.replace_root(&mut on.vault, new).unwrap();
    let whole = on.world.snapshot();
    let old = on.envelopes[2].clone();
    let earlier = |protection: &mut Simulated, source| {
        assert!(matches!(
            refused(recover(protection, source)),
            VaultError::EarlierRoot
        ));
    };

    earlier(&mut on.protection, Source::Previous);
    earlier(&mut on.protection, Source::Given(&old));
    // Without the latch the envelope itself says it, also when it is damaged.
    on.world.take_away(1, "latch");
    earlier(&mut on.protection, Source::Previous);
    let mut damaged = whole[0]["envelope"].clone();
    damaged.truncate(60);
    on.world.put(0, "envelope", &damaged);
    earlier(&mut on.protection, Source::Previous);
    // And the old envelope put back whole is held up by the latch.
    let world = World::of(&whole);
    world.put(0, "envelope", &old);
    let mut protection = protection(&world, Platform::Linux, 79);
    assert_eq!(why(&mut protection), Recovery::LatchDiffers);
    earlier(&mut protection, Source::Present);
}

/// What a newer keeper wrote is not taken for damage and not written over.
#[test]
fn a_newer_format_is_not_recovered_over() {
    let on = written();
    let whole = on.world.snapshot();
    for (at, name) in [(0, "envelope"), (1, "latch")] {
        let world = World::of(&whole);
        let mut newer = whole[at][name].clone();
        newer[4] = 2;
        world.put(at, name, &newer);
        let before = world.snapshot();
        let mut protection = protection(&world, Platform::Linux, 80);
        let unlocked = refused(by_entry(&mut protection, 4));
        let recovered = refused(recover(&mut protection, Source::Previous));
        for refusal in [unlocked, recovered] {
            // It names the file, for a person may have to move it aside.
            assert!(refusal.to_string().contains(&format!("'{name}'")));
            assert!(matches!(
                refusal,
                VaultError::OtherVersion { file } if file == name
            ));
        }
        assert_eq!(world.snapshot(), before);
    }
}

/// Moving the file aside is the way out that the message names: then the state
/// is one that can be recovered.
#[test]
fn a_file_of_another_version_that_was_moved_aside_is_recovered() {
    let mut on = written();
    let mut newer = on.envelopes[2].clone();
    newer[4] = 2;
    on.world.put(0, "envelope", &newer);
    for source in [Source::Present, Source::Given(&newer)] {
        let refusal = refused(recover(&mut on.protection, source));
        assert!(matches!(refusal, VaultError::OtherVersion { .. }));
    }
    on.world.take_away(0, "envelope");
    on.world.put(0, "moved aside", &newer);
    let opened = recover(&mut on.protection, Source::Previous).unwrap();
    assert_eq!(opened.vault.seq(), 4);
    assert_eq!(on.world.snapshot()[0]["moved aside"], newer);
}

/// Paragraph 74: a backup of an earlier root opens in folders of its own, with
/// the keys of that day, and the newer root notices nothing.
#[test]
fn a_backup_of_an_earlier_root_opens_at_its_own_place() {
    let mut on = written();
    let key = |vault: &Vault| vault.database_key().unwrap().raw().to_string();
    let earlier = key(&on.vault);
    let backup = on.envelopes[2].clone();
    let again = on
        .protection
        .give_again(&on.vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    let (new_entry, new_recovery) = (entry(6), recovery(7));
    let new = on
        .protection
        .next_root(&on.vault, &new_entry, &new_recovery, again)
        .unwrap();
    let newer = on.protection.replace_root(&mut on.vault, new).unwrap();
    let before = on.world.snapshot();

    // With the envelope laid there, and with the envelope given.
    let laid = World::default();
    laid.put(0, "envelope", &backup);
    let opened = by_entry(&mut protection(&laid, Platform::Linux, 81), 4).unwrap();
    assert_eq!(opened.latch, LatchFound::Missing);
    let empty = World::default();
    let mut elsewhere = protection(&empty, Platform::Linux, 82);
    let given = recover(&mut elsewhere, Source::Given(&backup)).unwrap();
    for (world, opened) in [(&laid, &opened.vault), (&empty, &given.vault)] {
        assert_eq!(key(opened), earlier);
        assert_eq!(opened.header().generation(), 1);
        let again = by_recovery(&mut protection(world, Platform::Linux, 83), 5).unwrap();
        assert_eq!(again.latch, LatchFound::Fitting);
    }

    assert_eq!(on.world.snapshot(), before);
    assert_ne!(key(&newer.vault), earlier);
    assert!(by_entry(&mut on.protection, 6).is_ok());
}

/// Paragraph 14: the MAC is looked at before the latch, so no state of the
/// latch hides that the envelope is damaged, and none is mended over it. And a
/// key that opens no slot learns nothing of the MAC.
#[test]
fn the_mac_comes_before_the_latch_and_the_slot_before_the_mac() {
    let on = written();
    let mut turned = on.envelopes[2].clone();
    *turned.last_mut().unwrap() ^= 1;
    on.world.put(0, "envelope", &turned);
    let latches: [fn(&World); 4] = [
        |_| (),
        |world| world.take_away(1, "latch"),
        |world| world.put(1, "latch", b"KLAT"),
        |world| world.cannot_read(1, "latch"),
    ];
    for latch in latches {
        let world = World::of(&on.world.snapshot());
        latch(&world);
        let before = world.snapshot();
        let mut protection = protection(&world, Platform::Linux, 84);
        assert_eq!(why(&mut protection), Recovery::EnvelopeDamaged);
        let refusal = refused(by_entry(&mut protection, 6));
        assert!(matches!(refusal, VaultError::KeyRefused));
        assert_eq!(world.snapshot(), before);
    }
}

fn is_unreadable(refusal: &VaultError) -> bool {
    // It says which file, and how to go on.
    let said = refusal.to_string();
    said.contains("'latch'")
        && said.contains("move the file aside")
        && matches!(refusal, VaultError::Unreadable { file: "latch", .. })
}

/// Paragraph 75: a latch that cannot be read may name a later root, another
/// device or a newer keeper. Nothing is recovered past it and nothing changes.
#[test]
fn a_latch_that_cannot_be_read_ends_every_recovery() {
    let foreign = {
        let world = World::default();
        let mut other = protection(&world, Platform::Linux, 77);
        other.create(&entry(4), &recovery(5), false).unwrap();
        world.snapshot()[0]["envelope"].clone()
    };
    let mut on = written();
    let earlier = on.envelopes[2].clone();
    let again = on
        .protection
        .give_again(&on.vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    let (new_entry, new_recovery) = (entry(6), recovery(7));
    let new = on
        .protection
        .next_root(&on.vault, &new_entry, &new_recovery, again)
        .unwrap();
    on.protection.replace_root(&mut on.vault, new).unwrap();
    let whole = on.world.snapshot();
    let mut newer = whole[1]["latch"].clone();
    newer[4] = 2;

    let envelopes: [fn(&World, &[u8]); 2] = [
        |world, _| world.take_away(0, "envelope"),
        |world, earlier| world.put(0, "envelope", earlier),
    ];
    for latch in [&whole[1]["latch"], &newer] {
        for envelope in envelopes {
            let world = World::of(&whole);
            world.put(1, "latch", latch);
            envelope(&world, &earlier);
            world.cannot_read(1, "latch");
            let before = world.snapshot();
            let mut protection = protection(&world, Platform::Linux, 85);
            for source in [
                Source::Present,
                Source::Previous,
                Source::Given(&earlier),
                Source::Given(&foreign),
            ] {
                let refusal = refused(recover(&mut protection, source));
                let missing = matches!(refusal, VaultError::Recovery(Recovery::EnvelopeMissing));
                assert!(is_unreadable(&refusal) || (missing && source == Source::Present));
                assert_eq!(world.snapshot(), before);
            }
        }
    }

    // An unlock does not take it for none either, and changes nothing.
    let world = World::of(&whole);
    world.cannot_read(1, "latch");
    let refusal = refused(by_entry(&mut protection(&world, Platform::Linux, 86), 6));
    assert!(is_unreadable(&refusal));
    assert_eq!(world.snapshot(), whole);

    // The way out that the message names: moved aside, it counts as none.
    let world = World::of(&whole);
    world.take_away(1, "latch");
    let opened = by_entry(&mut protection(&world, Platform::Linux, 87), 6).unwrap();
    assert_eq!(opened.latch, LatchFound::Missing);
    assert!(world.is_kept());
}

/// Paragraph 73, for a latch that came to stand there after the unlock.
#[test]
fn an_open_vault_does_not_write_over_a_newer_latch() {
    let mut on = written();
    let mut newer = on.world.snapshot()[1]["latch"].clone();
    newer[4] = 2;
    let limits = Limits {
        idle_s: 60,
        hard_s: 3_600,
    };
    on.world.put(1, "latch", &newer);
    let before = on.world.snapshot()[1].clone();
    on.protection
        .set_limits(&mut on.vault, limits, None)
        .unwrap();
    assert!(on.vault.latch_is_due());
    let refusal = refused(on.protection.mend(&mut on.vault));
    assert!(matches!(
        refusal,
        VaultError::OtherVersion { file: "latch" }
    ));
    assert_eq!(on.world.snapshot()[1], before);
}

/// Paragraph 79: with envelope and latch gone or damaged, the files before them
/// still say which root and which device this is, and how far it got.
#[test]
fn the_previous_files_speak_when_the_others_do_not() {
    let foreign = {
        let world = World::default();
        let mut other = protection(&world, Platform::Linux, 77);
        other.create(&entry(6), &recovery(7), false).unwrap();
        world.snapshot()[0]["envelope"].clone()
    };
    let mut on = written();
    let earlier = on.envelopes[2].clone();
    let again = on
        .protection
        .give_again(&on.vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    let (new_entry, new_recovery) = (entry(6), recovery(7));
    let new = on
        .protection
        .next_root(&on.vault, &new_entry, &new_recovery, again)
        .unwrap();
    let mut vault = on
        .protection
        .replace_root(&mut on.vault, new)
        .unwrap()
        .vault;
    let bundle = vault.envelope().bytes().to_vec();
    for idle_s in [600, 500] {
        let limits = Limits {
            idle_s,
            ..Limits::FIRST
        };
        on.protection.set_limits(&mut vault, limits, None).unwrap();
    }
    assert_eq!(vault.seq(), 6);
    let whole = on.world.snapshot();
    let others = [(0, "envelope.previous"), (1, "latch.previous")];
    // Each of the two: gone, or so damaged that it names nobody.
    let states = [(false, false), (false, true), (true, false), (true, true)];
    let cases = others.into_iter().enumerate();
    for ((at, (kept_at, kept)), damaged) in cases.flat_map(|one| states.map(|two| (one, two))) {
        let world = || {
            let world = World::of(&whole);
            world.take_away(0, "envelope");
            world.take_away(1, "latch");
            if damaged.0 {
                world.put(0, "envelope", b"KENV");
            }
            if damaged.1 {
                world.put(1, "latch", b"KLAT");
            }
            let (gone_at, gone) = others[1 - at];
            world.take_away(gone_at, gone);
            world
        };
        let given = |world: &World, bytes: &[u8], key: u8| {
            protection(world, Platform::Linux, 88)
                .recover(Source::Given(bytes), &PersonKey::Entry(&entry(key)))
        };
        let world_left = world();
        let before = world_left.snapshot();
        let refusal = refused(given(&world_left, &earlier, 4));
        assert!(
            matches!(refusal, VaultError::EarlierRoot),
            "{kept} {damaged:?}"
        );
        let refusal = refused(given(&world_left, &foreign, 6));
        assert!(
            matches!(refusal, VaultError::OtherDevice),
            "{kept} {damaged:?}"
        );
        assert_eq!(world_left.snapshot(), before);
        // The right bundle goes on above the sequence that is still proven.
        let opened = given(&world_left, &bundle, 6).unwrap().vault;
        assert_eq!(opened.seq(), 6, "{kept} {damaged:?}");

        for (byte, expected) in [(4, true), (60, false)] {
            let world = world();
            let mut turned = whole[kept_at][kept].clone();
            turned[byte] ^= 0x40;
            world.put(kept_at, kept, &turned);
            let result = given(&world, &bundle, 6);
            let newer = matches!(&result, Err(VaultError::OtherVersion { file }) if *file == kept);
            assert_eq!(newer, expected, "{kept} {byte}");
        }
    }
}

/// One of the two stands whole and the other does not: what stands is asked as
/// ever, and the previous files too.
#[test]
fn the_previous_files_speak_beside_one_that_stands() {
    let mut on = written();
    for idle_s in [600, 500] {
        let limits = Limits {
            idle_s,
            ..Limits::FIRST
        };
        on.protection
            .set_limits(&mut on.vault, limits, None)
            .unwrap();
    }
    let whole = on.world.snapshot();
    let first = on.envelopes[0].clone();
    // The latch had not followed for a while and names an early sequence. The
    // envelope is damaged, and the one before it is the only later word.
    let early = {
        let world = protected().0;
        world.snapshot()[1]["latch"].clone()
    };
    let world = World::of(&whole);
    world.put(0, "envelope", b"KENV");
    world.put(1, "latch", &early);
    let mut protection = protection(&world, Platform::Linux, 89);
    let opened = recover(&mut protection, Source::Given(&first)).unwrap();
    assert_eq!(opened.vault.seq(), 5);
}

/// Every row of vault format §48 & §73/§75 before any key is known, without
/// changing a byte on disk.
#[test]
fn check_unopened_covers_every_row_of_paragraph_48_without_writing() {
    // 1. Neither envelope, latch, nor encrypted store -> Never.
    let empty = World::default();
    assert_eq!(
        protection(&empty, Platform::Linux, 90)
            .check_unopened(false)
            .unwrap(),
        Standing::Never
    );
    // 2. Neither envelope nor latch, but encrypted store found -> Recovery.
    assert_eq!(
        protection(&empty, Platform::Linux, 90)
            .check_unopened(true)
            .unwrap(),
        Standing::Recovery
    );

    // Build a real protected installation: `written()` advances to seq = 3
    // (envelopes 1, 2, 3), and one more `set_limits` advances to seq = 4.
    let mut on = written();
    assert_eq!(on.vault.seq(), 3);
    let older_envelope = on.envelopes[0].clone(); // seq = 1
    let limits = Limits {
        idle_s: 600,
        ..Limits::FIRST
    };
    on.protection
        .set_limits(&mut on.vault, limits, None)
        .unwrap();
    assert_eq!(on.vault.seq(), 4);
    assert_eq!(on.protection.envelope().unwrap().seq, 4);
    let healthy = on.world.snapshot();

    // 3. Healthy (envelope seq == latch seq) -> Protected.
    let w = World::of(&healthy);
    assert_eq!(
        protection(&w, Platform::Linux, 91)
            .check_unopened(true)
            .unwrap(),
        Standing::Protected
    );
    assert_eq!(w.snapshot(), healthy);

    // 4. Envelope present, latch absent -> Protected (§48 row 4).
    let w = World::of(&healthy);
    w.take_away(1, "latch");
    let snap = w.snapshot();
    assert_eq!(
        protection(&w, Platform::Linux, 91)
            .check_unopened(true)
            .unwrap(),
        Standing::Protected
    );
    assert_eq!(w.snapshot(), snap);

    // 5. Envelope absent, latch present -> Recovery (§48 row 3).
    let w = World::of(&healthy);
    w.take_away(0, "envelope");
    let snap = w.snapshot();
    assert_eq!(
        protection(&w, Platform::Linux, 91)
            .check_unopened(false)
            .unwrap(),
        Standing::Recovery
    );
    assert_eq!(w.snapshot(), snap);

    // 6. Envelope seq < latch seq -> EnvelopeOlder (§48 row 5).
    let w = World::of(&healthy);
    w.put(0, "envelope", &older_envelope);
    let snap = w.snapshot();
    assert!(matches!(
        protection(&w, Platform::Linux, 91).check_unopened(true),
        Err(VaultError::Recovery(Recovery::EnvelopeOlder))
    ));
    assert_eq!(w.snapshot(), snap);

    // 7. Envelope seq > latch seq (crashed between envelope & latch) -> Protected (§48 row 6).
    let w = World::of(&healthy);
    let earlier_latch = {
        let p = World::default();
        let mut prot = protection(&p, Platform::Linux, 7);
        prot.create(&entry(10), &recovery(20), false).unwrap();
        p.snapshot()[1]["latch"].clone()
    };
    // Same root's seq 1 latch (from on.world's latch.previous written during set_limits).
    let prev_latch = healthy[1]["latch.previous"].clone();
    w.put(1, "latch", &prev_latch);
    assert_eq!(
        protection(&w, Platform::Linux, 91)
            .check_unopened(true)
            .unwrap(),
        Standing::Protected
    );

    // 8. Latch from another root/installation -> LatchDiffers.
    let w = World::of(&healthy);
    w.put(1, "latch", &earlier_latch);
    assert!(matches!(
        protection(&w, Platform::Linux, 91).check_unopened(true),
        Err(VaultError::Recovery(Recovery::LatchDiffers))
    ));

    // 9. Corrupt / truncated latch -> LatchDiffers.
    let w = World::of(&healthy);
    w.put(1, "latch", b"KLAT");
    assert!(matches!(
        protection(&w, Platform::Linux, 91).check_unopened(true),
        Err(VaultError::Recovery(Recovery::LatchDiffers))
    ));

    // 10. Unknown version latch (§73) -> OtherVersion { file: "latch" }.
    let w = World::of(&healthy);
    let mut newer_latch = healthy[1]["latch"].clone();
    newer_latch[4] = 99;
    w.put(1, "latch", &newer_latch);
    assert!(matches!(
        protection(&w, Platform::Linux, 91).check_unopened(true),
        Err(VaultError::OtherVersion { file: "latch" })
    ));

    // 11. Corrupt / truncated envelope -> EnvelopeDamaged.
    let w = World::of(&healthy);
    w.put(0, "envelope", b"KENV");
    assert!(matches!(
        protection(&w, Platform::Linux, 91).check_unopened(true),
        Err(VaultError::Recovery(Recovery::EnvelopeDamaged))
    ));

    // 12. Unknown version envelope (§73) -> OtherVersion { file: "envelope" }.
    let w = World::of(&healthy);
    let mut newer_env = healthy[0]["envelope"].clone();
    newer_env[4] = 99;
    w.put(0, "envelope", &newer_env);
    assert!(matches!(
        protection(&w, Platform::Linux, 91).check_unopened(true),
        Err(VaultError::OtherVersion { file: "envelope" })
    ));
}
