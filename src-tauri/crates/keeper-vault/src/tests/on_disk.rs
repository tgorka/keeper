//! Opening and changing an installation, step by step as a caller does it.

use super::disk::{Sim, Snapshot, Trouble};
use super::envelope_rules::{point, DOUBLE, POINT};
use super::{
    by_entry, by_recovery, cut_parts, entry, parts, protected, protected_on, protection, recovery,
    refused, Dice, Given, World,
};
use crate::PersonKey;
use crate::{
    judge, BootId, BootNs, EnrolmentId, Envelope, Folder, Folders, FormatError, Grant, GrantKey,
    HardwareKey, HardwareRequest, HardwareSlot, Kind, LatchFound, Limits, Moment, Platform,
    Protection, Standing, Times, UtcMs, Vault, VaultError, Wish,
};

fn kinds(vault: &Vault) -> Vec<Kind> {
    vault.envelope().ways().map(|(kind, _)| kind).collect()
}

fn database_key(vault: &Vault) -> String {
    vault.database_key().unwrap().raw().to_string()
}

#[test]
fn a_new_installation_opens_with_either_key_and_no_other() {
    let (world, mut protection, unlocked) = protected();
    let vault = unlocked.vault;
    assert_eq!((vault.seq(), vault.header().generation()), (1, 1));
    assert_eq!(vault.policy().limits(), Limits::FIRST);
    assert_eq!(kinds(&vault), [Kind::Entry, Kind::Recovery]);
    assert!(!vault.latch_is_due());

    let before = world.snapshot();
    for opened in [
        by_entry(&mut protection, 4),
        by_recovery(&mut protection, 5),
    ] {
        let opened = opened.unwrap();
        assert_eq!(opened.latch, LatchFound::Fitting);
        assert_eq!(database_key(&opened.vault), database_key(&vault));
    }
    // A key that opens the other slot does not count for this one.
    for wrong in [
        by_entry(&mut protection, 5),
        by_entry(&mut protection, 6),
        by_recovery(&mut protection, 4),
        by_recovery(&mut protection, 6),
    ] {
        assert!(matches!(refused(wrong), VaultError::KeyRefused));
    }
    assert_eq!(world.snapshot(), before);
    let names: Vec<_> = before[0].keys().chain(before[1].keys()).collect();
    assert_eq!(names, ["envelope", "latch"]);
}

#[test]
fn both_keys_have_to_be_different() {
    let world = World::default();
    let mut protection = protection(&world, Platform::Linux, 1);
    let refusal = refused(protection.create(&entry(4), &recovery(4), false));
    assert!(matches!(refusal, VaultError::KeyInUse));
    assert_eq!(world.snapshot(), Snapshot::default());
}

#[test]
fn a_failing_random_source_stops_everything() {
    for bytes in 0..(16 + 16 + 32 + 2 * (16 + 32 + 24)) {
        let world = World::default();
        let [envelopes, latches] = world.folders();
        let mut source = vec![0; bytes];
        crate::Random::fill(&mut Dice(1), &mut source).unwrap();
        let mut protection = Protection::with_random(
            Platform::Linux,
            Folders { envelopes, latches },
            Given(source),
        );
        let refusal = refused(protection.create(&entry(4), &recovery(5), false));
        assert!(matches!(refusal, VaultError::Random(_)), "{bytes}");
        assert_eq!(world.snapshot(), Snapshot::default());
    }
}

/// The table of paragraph 48.
#[test]
fn what_stands_there_says_what_it_means() {
    let (whole, _, _) = protected();
    let whole = whole.snapshot();
    let world = |envelope: bool, latch: bool| {
        let mut snapshot = whole.clone();
        if !envelope {
            snapshot[0].clear();
        }
        if !latch {
            snapshot[1].clear();
        }
        World::of(&snapshot)
    };
    let cases = [
        (false, false, false, Standing::Never),
        (false, false, true, Standing::Recovery),
        (false, true, false, Standing::Recovery),
        (false, true, true, Standing::Recovery),
        (true, false, false, Standing::Protected),
        (true, false, true, Standing::Protected),
        (true, true, false, Standing::Protected),
        (true, true, true, Standing::Protected),
    ];
    for (envelope, latch, store, meaning) in cases {
        let world = world(envelope, latch);
        let mut protection = protection(&world, Platform::Linux, 2);
        assert_eq!(protection.standing(store).unwrap(), meaning);

        let before = world.snapshot();
        let created = protection.create(&entry(6), &recovery(7), store);
        assert_eq!(created.is_ok(), meaning == Standing::Never);
        if meaning != Standing::Never {
            assert_eq!(world.snapshot(), before);
        }
    }

    // A file of the previous envelope alone is a sign as well, and a file of an
    // interrupted write is none.
    let [envelopes, latches] = &whole;
    let world = World::default();
    world.put(0, "envelope.new", &envelopes["envelope"]);
    world.put(1, "latch.new", &latches["latch"]);
    let protection = protection(&world, Platform::Linux, 2);
    assert_eq!(protection.standing(false).unwrap(), Standing::Never);
    world.put(0, "envelope.previous", &envelopes["envelope"]);
    assert_eq!(protection.standing(false).unwrap(), Standing::Recovery);
}

#[test]
fn a_missing_latch_is_written_again_and_told() {
    let (world, mut protection, _) = protected();
    let latch = world.snapshot()[1]["latch"].clone();
    world.take_away(1, "latch");
    assert_eq!(
        by_entry(&mut protection, 4).unwrap().latch,
        LatchFound::Missing
    );
    assert_eq!(world.snapshot()[1]["latch"], latch);
    assert_eq!(
        by_entry(&mut protection, 4).unwrap().latch,
        LatchFound::Fitting
    );
}

/// Paragraph 49: the unlock counts although the latch cannot be written, the
/// vault says so, and the next change writes it.
#[test]
fn a_latch_that_cannot_be_written_stays_due() {
    let (world, mut protection, _) = protected();
    world.take_away(1, "latch");
    // Twice two steps make the envelope count as written, two remove what was
    // unfinished, and then the latch finds no room.
    world.trouble(2 + 2 + 2, Trouble::NoSpace);
    let mut vault = by_entry(&mut protection, 4).unwrap().vault;
    assert!(vault.latch_is_due());
    assert!(!world.snapshot()[1].contains_key("latch"));

    world.no_trouble();
    protection.mend(&mut vault).unwrap();
    assert!(!vault.latch_is_due());
    assert!(world.snapshot()[1].contains_key("latch"));
}

#[test]
fn a_password_entry_is_changed_with_both_side_by_side() {
    let (_, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let database = database_key(&vault);
    let (_, old) = vault.envelope().ways().next().unwrap();

    let again = protection
        .give_again(&vault, &PersonKey::Recovery(&recovery(5)))
        .unwrap();
    let new = protection.add_entry(&mut vault, &entry(6), again).unwrap();
    let ways: Vec<_> = vault.envelope().ways().collect();
    assert_eq!(ways[0], (Kind::Entry, old));
    assert_eq!(ways[1], (Kind::Entry, new));
    for byte in [4, 6] {
        let opened = by_entry(&mut protection, byte).unwrap().vault;
        assert_eq!(database_key(&opened), database);
    }

    // The old one goes only when the new one has opened, and not for a proof of
    // the one that would go or of another kind.
    for wrong in [
        PersonKey::Entry(&entry(4)),
        PersonKey::Recovery(&recovery(5)),
    ] {
        let again = protection.give_again(&vault, &wrong).unwrap();
        let refusal = refused(protection.retire(&mut vault, old, again));
        assert!(matches!(refusal, VaultError::NoSuchWay));
    }
    let again = protection
        .give_again(&vault, &PersonKey::Entry(&entry(6)))
        .unwrap();
    protection.retire(&mut vault, old, again).unwrap();
    assert_eq!(kinds(&vault), [Kind::Entry, Kind::Recovery]);
    assert_eq!(vault.seq(), 3);
    assert!(matches!(
        refused(by_entry(&mut protection, 4)),
        VaultError::KeyRefused
    ));
    assert_eq!(
        database_key(&by_entry(&mut protection, 6).unwrap().vault),
        database
    );

    // The last of a kind stays.
    let again = protection
        .give_again(&vault, &PersonKey::Entry(&entry(6)))
        .unwrap();
    let refusal = refused(protection.retire(&mut vault, new, again));
    assert!(matches!(refusal, VaultError::NoSuchWay));
}

#[test]
fn a_new_way_in_needs_a_proof_and_a_fresh_key() {
    let (world, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let before = world.snapshot();
    let again = |protection: &super::Simulated, vault: &Vault| {
        protection
            .give_again(vault, &PersonKey::Entry(&entry(4)))
            .unwrap()
    };
    // The key of either slot is in use, whatever kind the new one would be.
    for byte in [4, 5] {
        let proof = again(&protection, &vault);
        let refusal = refused(protection.add_entry(&mut vault, &entry(byte), proof));
        assert!(matches!(refusal, VaultError::KeyInUse));
        let proof = again(&protection, &vault);
        let refusal = refused(protection.add_recovery(&mut vault, &recovery(byte), proof));
        assert!(matches!(refusal, VaultError::KeyInUse));
    }
    // A proof of another installation is none.
    let (_, other, foreign) = {
        let world = World::default();
        let mut other = super::protection(&world, Platform::Linux, 77);
        let unlocked = other.create(&entry(4), &recovery(5), false).unwrap();
        (world, other, unlocked.vault)
    };
    let proof = again(&other, &foreign);
    let refusal = refused(protection.add_entry(&mut vault, &entry(6), proof));
    assert!(matches!(refusal, VaultError::KeyNeeded));
    assert_eq!(world.snapshot(), before);

    // One change at a time.
    let proof = again(&protection, &vault);
    protection.add_entry(&mut vault, &entry(6), proof).unwrap();
    let proof = again(&protection, &vault);
    let refusal = refused(protection.add_recovery(&mut vault, &recovery(7), proof));
    assert!(matches!(refusal, VaultError::ChangeUnderWay));
}

fn moment(now_ns: u64) -> Moment {
    Moment {
        boot: BootId([8; 16]),
        now: BootNs(now_ns),
    }
}

#[test]
fn android_seals_the_key_of_its_hardware() {
    let (world, mut protection, unlocked) = protected_on(Platform::Android);
    let mut vault = unlocked.vault;
    let draft = protection.draft_hardware(&vault).unwrap();
    let (alias, associated) = (draft.alias(), draft.associated().unwrap());
    let hardware = *draft.secret();
    let new = draft.android([1; 12], [2; 32], [3; 16]);
    let again = protection
        .give_again(&vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    let slot = protection.add_hardware(&mut vault, new, again).unwrap();
    assert_eq!(kinds(&vault), [Kind::Entry, Kind::Hardware, Kind::Recovery]);
    assert_eq!(vault.envelope().aliases(), std::slice::from_ref(&alias));
    assert!(alias.starts_with("keeper.rest.v1.") && alias.len() == 15 + 3 * 32 + 2);

    let granting = GrantKey::new(&[9; 32]);
    let presence = by_entry(&mut protection, 4).unwrap().presence;
    let grant = Grant::issue(presence, &vault, moment(5)).unwrap();
    let grant = Grant::read(&grant.seal(&granting).unwrap(), &granting).unwrap();
    let envelope = protection.envelope().unwrap();
    // One look at the grant, one question to the hardware, one try.
    let ask = |envelope: &Envelope, then: &dyn Fn(HardwareSlot) -> HardwareKey| {
        let granted = grant.holds(moment(6)).unwrap();
        envelope.hardware(granted).map(then)
    };
    let granted = grant.holds(moment(6)).unwrap();
    let asked = envelope.hardware(granted).unwrap();
    assert_eq!((asked.id(), asked.alias()), (slot, alias.clone()));
    let request = asked.request().unwrap();
    assert!(matches!(
        &request,
        HardwareRequest::Android { iv, sealed, tag, associated: bound }
            if (iv, sealed, tag) == (&[1; 12], &[2; 32], &[3; 16]) && *bound == associated
    ));
    let key = asked.key(&hardware).unwrap();
    let opened = protection.unlock_by_hardware(key).unwrap();
    assert_eq!(database_key(&opened.vault), database_key(&vault));
    let wrong = ask(&envelope, &|slot| slot.key(&[7; 32]).unwrap()).unwrap();
    assert!(matches!(
        refused(protection.unlock_by_hardware(wrong)),
        VaultError::KeyRefused
    ));

    // The name to delete is told when the envelope without it stands.
    let gone = protection.retire_hardware(&mut vault, slot).unwrap();
    assert_eq!(gone, alias);
    assert_eq!(kinds(&vault), [Kind::Entry, Kind::Recovery]);
    let right = |slot: HardwareSlot| slot.key(&hardware).unwrap();
    assert!(ask(&protection.envelope().unwrap(), &right).is_none());
    let kept = ask(&envelope, &right).unwrap();
    assert!(protection.unlock_by_hardware(kept).is_err());
    assert!(protection.retire_hardware(&mut vault, slot).is_err());
    drop(world);
}

#[test]
fn an_iphone_agrees_on_the_key_of_its_hardware() {
    let (_, mut protection, unlocked) = protected_on(Platform::Ios);
    let mut vault = unlocked.vault;
    let mut wrong = point(DOUBLE);
    wrong[64] ^= 1;
    let draft = protection.draft_hardware(&vault).unwrap();
    assert!(draft.apple(point(POINT), wrong, &[4; 32]).is_err());

    let draft = protection.draft_hardware(&vault).unwrap();
    let new = draft.apple(point(POINT), point(DOUBLE), &[4; 32]).unwrap();
    let again = protection
        .give_again(&vault, &PersonKey::Recovery(&recovery(5)))
        .unwrap();
    protection.add_hardware(&mut vault, new, again).unwrap();

    let presence = by_entry(&mut protection, 4).unwrap().presence;
    let grant = Grant::issue(presence, &vault, moment(5)).unwrap();
    let envelope = protection.envelope().unwrap();
    let ask = || {
        let granted = grant.holds(moment(5)).unwrap();
        envelope.hardware(granted).unwrap()
    };
    let asked = ask();
    assert!(matches!(
        asked.request().unwrap(),
        HardwareRequest::Apple { device_public, peer_public }
            if (device_public, peer_public) == (point(POINT), point(DOUBLE))
    ));
    let key = asked.key(&[4; 32]).unwrap();
    assert!(protection.unlock_by_hardware(key).is_ok());
    let wrong = ask().key(&[5; 32]).unwrap();
    assert!(protection.unlock_by_hardware(wrong).is_err());
}

#[test]
fn a_computer_has_no_hardware_way_in() {
    for platform in [Platform::Linux, Platform::MacOs] {
        let (_, mut protection, unlocked) = protected_on(platform);
        assert!(matches!(
            refused(protection.draft_hardware(&unlocked.vault)),
            VaultError::Format(FormatError::OtherPlatform)
        ));
    }
}

const TIMES: Times = Times {
    now_ms: UtcMs(1_000),
    last_unlock_ms: UtcMs(500),
};

#[test]
fn a_verdict_is_written_before_it_acts() {
    let (_, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let wish = Wish {
        rev: 1,
        idle_s: Some(3_600),
        hard_s: Some(7_200),
        lock_ms: Some(UtcMs(900)),
    };
    let verdict = judge(vault.policy(), Some(&wish), TIMES);
    assert!(verdict.locks());
    let (locks, question, written) = parts(protection.note(&mut vault, &verdict));
    assert!(locks && written.is_ok());
    assert_eq!(question, verdict.question());
    let on_disk = by_entry(&mut protection, 4).unwrap().vault;
    assert_eq!(on_disk.policy(), verdict.next().unwrap());
    assert_eq!(on_disk.policy().lock_seen_ms(), UtcMs(900));
    // The same wish again, also after a restart: no second lock.
    assert!(!judge(on_disk.policy(), Some(&wish), TIMES).locks());

    // A verdict over an earlier policy is not written.
    let (locks, question, written) = parts(protection.note(&mut vault, &verdict));
    // Its question still stands, but it does not lock again.
    assert!(!locks && question == verdict.question());
    assert!(matches!(refused(written), VaultError::MovedOn));
    // One that changes nothing writes nothing.
    let nothing = judge(vault.policy(), None, TIMES);
    let (locks, _, written) = parts(protection.note(&mut vault, &nothing));
    assert!(!locks && written.is_ok());
    assert_eq!(vault.seq(), 2);
}

#[test]
fn a_looser_limit_waits_for_a_key_given_again() {
    let (_, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let looser = |rev, idle_s| Wish {
        rev,
        idle_s: Some(idle_s),
        ..Wish::default()
    };
    let first = judge(vault.policy(), Some(&looser(1, 1_200)), TIMES);
    parts(protection.note(&mut vault, &first)).2.unwrap();
    let second = judge(vault.policy(), Some(&looser(2, 1_800)), TIMES);
    parts(protection.note(&mut vault, &second)).2.unwrap();
    assert_eq!(vault.policy().limits().idle_s, 900);

    let again = |protection: &super::Simulated, vault: &Vault| {
        protection
            .give_again(vault, &PersonKey::Recovery(&recovery(5)))
            .unwrap()
    };
    let proof = again(&protection, &vault);
    let refusal = refused(protection.answer(&mut vault, &first.question().unwrap(), proof));
    assert!(matches!(refusal, VaultError::QuestionOver));

    let question = second.question().unwrap();
    let proof = again(&protection, &vault);
    protection.answer(&mut vault, &question, proof).unwrap();
    assert_eq!(vault.policy().limits().idle_s, 1_800);
    // One question, one answer.
    let proof = again(&protection, &vault);
    let refusal = refused(protection.answer(&mut vault, &question, proof));
    assert!(matches!(refusal, VaultError::QuestionOver));
    let on_disk = by_entry(&mut protection, 4).unwrap().vault;
    assert_eq!(on_disk.policy().limits().idle_s, 1_800);
}

#[test]
fn a_person_at_the_device_sets_limits_too() {
    let (_, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let limits = |idle_s, hard_s| Limits { idle_s, hard_s };
    protection
        .set_limits(&mut vault, limits(600, 86_400), None)
        .unwrap();
    // One tighter and one looser is looser.
    let refusal = refused(protection.set_limits(&mut vault, limits(60, 86_401), None));
    assert!(matches!(refusal, VaultError::KeyNeeded));
    for out in [limits(59, 86_400), limits(600, 604_801)] {
        let again = protection
            .give_again(&vault, &PersonKey::Entry(&entry(4)))
            .unwrap();
        let refusal = refused(protection.set_limits(&mut vault, out, Some(again)));
        assert!(matches!(refusal, VaultError::Bounds(_)));
    }
    let again = protection
        .give_again(&vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    protection
        .set_limits(&mut vault, limits(3_600, 604_800), Some(again))
        .unwrap();
    assert_eq!(vault.policy().limits(), limits(3_600, 604_800));
    // No change writes nothing.
    let seq = vault.seq();
    protection
        .set_limits(&mut vault, limits(3_600, 604_800), None)
        .unwrap();
    assert_eq!(vault.seq(), seq);
}

#[test]
fn a_cut_off_counts_once_and_until_a_new_pairing() {
    let (world, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let mut cut_off = |vault: &mut Vault, enrolment, number| {
        cut_parts(protection.cut_off(vault, EnrolmentId(enrolment), number))
    };
    for enrolment in [[0; 16], [1; 16]] {
        let (locks, written) = cut_off(&mut vault, enrolment, 1);
        assert!(!locks && matches!(refused(written), VaultError::Pairing));
    }
    let mut enrolling = super::protection(&world, Platform::Linux, 3);
    enrolling
        .enrol(&mut vault, EnrolmentId([1; 16]), None)
        .unwrap();
    for (enrolment, number) in [([2; 16], 7), ([1; 16], 0)] {
        let (locks, written) = cut_off(&mut vault, enrolment, number);
        assert!(!locks && written.is_err());
    }
    for (number, new) in [(7, true), (7, false), (6, false), (1, false), (8, true)] {
        let (locks, written) = cut_off(&mut vault, [1; 16], number);
        assert!(locks == new && written.is_ok(), "{number}");
    }
    assert_eq!(vault.policy().cut(), Some(8));

    // The pairing that was cut does not come back, and another needs a key.
    assert!(protection
        .enrol(&mut vault, EnrolmentId([1; 16]), None)
        .is_err());
    let refusal = refused(protection.enrol(&mut vault, EnrolmentId([2; 16]), None));
    assert!(matches!(refusal, VaultError::KeyNeeded));
    let again = protection
        .give_again(&vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    protection
        .enrol(&mut vault, EnrolmentId([2; 16]), Some(again))
        .unwrap();
    let policy = by_entry(&mut protection, 4).unwrap().vault;
    assert_eq!(policy.policy().enrolment(), Some(EnrolmentId([2; 16])));
    assert_eq!(policy.policy().cut(), None);
}

/// A write that seemed to fail and did arrive: the vault takes over what
/// stands and the caller decides anew.
#[test]
fn a_vault_that_is_behind_the_disk_looks_again() {
    let (_, mut protection, unlocked) = protected();
    let mut behind = by_entry(&mut protection, 4).unwrap().vault;
    let mut ahead = unlocked.vault;
    let tighter = |idle_s| Limits {
        idle_s,
        ..Limits::FIRST
    };
    protection
        .set_limits(&mut ahead, tighter(600), None)
        .unwrap();
    let refusal = refused(protection.set_limits(&mut behind, tighter(300), None));
    assert!(matches!(refusal, VaultError::MovedOn));
    assert_eq!(behind.policy().limits().idle_s, 600);
    protection
        .set_limits(&mut behind, tighter(300), None)
        .unwrap();
    assert_eq!(behind.seq(), 3);
}

#[test]
fn a_new_root_has_new_keys_and_goes_on_counting() {
    let (world, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    protection
        .enrol(&mut vault, EnrolmentId([1; 16]), None)
        .unwrap();
    let before = database_key(&vault);
    let again = |protection: &super::Simulated, vault: &Vault| {
        protection
            .give_again(vault, &PersonKey::Entry(&entry(4)))
            .unwrap()
    };
    let (new_entry, new_recovery) = (entry(6), recovery(7));
    for (one, other) in [(4, 7), (6, 5), (6, 6), (5, 7)] {
        let (one, other) = (entry(one), recovery(other));
        let proof = again(&protection, &vault);
        let refusal = refused(protection.next_root(&vault, &one, &other, proof));
        assert!(matches!(refusal, VaultError::KeyInUse));
    }

    let proof = again(&protection, &vault);
    let new = protection
        .next_root(&vault, &new_entry, &new_recovery, proof)
        .unwrap();
    let next = protection.replace_root(&mut vault, new).unwrap().vault;
    assert_eq!(next.header().installation(), vault.header().installation());
    assert_ne!(next.header().root(), vault.header().root());
    assert_eq!(next.header().generation(), 2);
    assert_eq!((next.seq(), next.policy()), (3, vault.policy()));
    assert_ne!(database_key(&next), before);
    assert!(by_entry(&mut protection, 4).is_err());
    assert!(by_recovery(&mut protection, 7).is_ok());

    // The old vault writes nothing any more.
    let on_disk = world.snapshot();
    let refusal = refused(protection.enrol(&mut vault, EnrolmentId([2; 16]), None));
    assert!(matches!(refusal, VaultError::Recovery(_)));
    assert_eq!(world.snapshot(), on_disk);
}

/// The migration keeps the next root in folders of its own until it switches.
#[test]
fn a_new_root_can_stand_beside_the_present_one() {
    let (world, mut protection, unlocked) = protected();
    let vault = unlocked.vault;
    let again = protection
        .give_again(&vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    let (new_entry, new_recovery) = (entry(6), recovery(7));
    let new = protection
        .next_root(&vault, &new_entry, &new_recovery, again)
        .unwrap();
    let before = world.snapshot();
    let beside = World::default();
    let mut staging = super::protection(&beside, Platform::Linux, 3);
    staging.write_new_root(new).unwrap();
    assert_eq!(world.snapshot(), before);
    assert!(by_entry(&mut staging, 6).is_ok());

    let again = protection
        .give_again(&vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    let new = protection
        .next_root(&vault, &new_entry, &new_recovery, again)
        .unwrap();
    let refusal = refused(staging.write_new_root(new));
    assert!(matches!(refusal, VaultError::AlreadyProtected));
}

/// A disk that gives back other bytes than were written.
struct Lying(Sim);

impl Folder for Lying {
    type New = usize;

    fn names(&self) -> std::io::Result<Vec<std::ffi::OsString>> {
        self.0.names()
    }

    fn read(&self, name: &str, most: usize) -> std::io::Result<Option<Vec<u8>>> {
        let mut read = self.0.read(name, most)?;
        if let Some(last) = read.as_mut().and_then(|bytes| bytes.last_mut()) {
            *last ^= u8::from(name.ends_with(".new"));
        }
        Ok(read)
    }

    fn create(&self, name: &str) -> std::io::Result<usize> {
        self.0.create(name)
    }

    fn write(&self, new: &mut usize, bytes: &[u8]) -> std::io::Result<()> {
        self.0.write(new, bytes)
    }

    fn sync(&self, new: usize) -> std::io::Result<()> {
        self.0.sync(new)
    }

    fn sync_file(&self, name: &str) -> std::io::Result<bool> {
        self.0.sync_file(name)
    }

    fn rename(&self, from: &str, to: &str) -> std::io::Result<()> {
        self.0.rename(from, to)
    }

    fn remove(&self, name: &str) -> std::io::Result<bool> {
        self.0.remove(name)
    }

    fn sync_folder(&self) -> std::io::Result<()> {
        self.0.sync_folder()
    }
}

/// Paragraph 21: what was written is read again and opened before it takes the
/// place of what stands.
#[test]
fn what_does_not_read_back_and_open_takes_nobodys_place() {
    let (world, protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let before = world.snapshot();
    let [envelopes, latches] = world.folders();
    let folders = Folders {
        envelopes: Lying(envelopes),
        latches,
    };
    let mut lying = Protection::with_random(Platform::Linux, folders, Dice(2));
    let tighter = Limits {
        idle_s: 60,
        hard_s: 3_600,
    };
    let refusal = refused(lying.set_limits(&mut vault, tighter, None));
    assert!(matches!(refusal, VaultError::Io(_)));
    assert_eq!((vault.seq(), world.snapshot()), (1, before.clone()));

    // An envelope whose new way in does not open with the key that came back:
    // under another key, or in another slot than the one that was added.
    let next = vault.next(&vault.envelope.slots, vault.policy()).unwrap();
    let heads: Vec<_> = next.slots.iter().map(|slot| slot.head).collect();
    let (first, mut last) = (heads[0], heads[1]);
    last.kind = Kind::Entry;
    let (right, wrong) = (entry(4), entry(6));
    for fresh in [(first, &wrong.0), (last, &right.0)] {
        let refusal = refused(protection.write_envelope(&next, &vault.root, &[fresh], true));
        assert!(matches!(refusal, VaultError::Io(_)));
        assert_eq!(world.snapshot(), before);
    }
    let fresh = [(first, &right.0)];
    protection
        .write_envelope(&next, &vault.root, &fresh, true)
        .unwrap();
}

/// Paragraph 70: a lock that cannot be noted is carried out all the same, does
/// not come twice while the vault is there, and is noted at the next chance.
#[test]
fn a_lock_that_cannot_be_noted_locks_all_the_same() {
    let wish = Wish {
        rev: 1,
        idle_s: Some(60),
        hard_s: Some(604_800),
        lock_ms: Some(UtcMs(900)),
    };
    let steps = {
        let (world, mut protection, unlocked) = protected();
        let mut vault = unlocked.vault;
        world.no_trouble();
        let verdict = judge(vault.policy(), Some(&wish), TIMES);
        parts(protection.note(&mut vault, &verdict)).2.unwrap();
        world.steps()
    };
    let mut failed = 0;
    for trouble in [Trouble::NoSpace, Trouble::Kill] {
        for step in 0..steps {
            let (world, mut protection, unlocked) = protected();
            let mut vault = unlocked.vault;
            let verdict = judge(vault.policy(), Some(&wish), TIMES);
            world.trouble(step, trouble);
            let (locks, question, written) = parts(protection.note(&mut vault, &verdict));
            assert!(locks, "{step}");
            // The tighter limit holds and the looser one is asked for.
            assert_eq!(vault.policy(), verdict.next().unwrap());
            assert_eq!(question, verdict.question());
            assert_eq!(vault.note_is_due(), written.is_err());
            failed += usize::from(written.is_err());
            assert!(!judge(vault.policy(), Some(&wish), TIMES).locks());
            let (locks, ..) = parts(protection.note(&mut vault, &verdict));
            assert!(!locks, "{step}");

            if trouble == Trouble::NoSpace {
                world.no_trouble();
                protection.mend(&mut vault).unwrap();
                assert!(!vault.note_is_due() && !vault.latch_is_due());
                // Said to be written, so no power cut takes it back.
                assert!(world.is_kept(), "{step}");
            }
            // Whatever is left opens, and at worst it locks once more.
            for ending in world.endings() {
                let left = World::of(&ending);
                let mut later = super::protection(&left, Platform::Linux, 9);
                let on_disk = by_entry(&mut later, 4).unwrap().vault;
                let more = judge(on_disk.policy(), Some(&wish), TIMES);
                assert!(!(trouble == Trouble::NoSpace && more.locks()), "{step}");
                if more.locks() {
                    let unlocked = Times {
                        now_ms: UtcMs(1_200),
                        last_unlock_ms: UtcMs(1_100),
                    };
                    assert!(!judge(on_disk.policy(), Some(&wish), unlocked).locks());
                }
            }
        }
    }
    // The twelve steps of the envelope, in both ways; a latch is only due.
    assert_eq!(failed, 2 * 12);
}

/// What could not be noted goes out with whatever is written next.
#[test]
fn a_change_takes_along_what_was_not_noted() {
    let (world, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let wish = Wish {
        rev: 1,
        hard_s: Some(3_600),
        lock_ms: Some(UtcMs(900)),
        ..Wish::default()
    };
    let verdict = judge(vault.policy(), Some(&wish), TIMES);
    world.trouble(2, Trouble::NoSpace);
    let (locks, _, written) = parts(protection.note(&mut vault, &verdict));
    assert!(locks && written.is_err());
    // What holds is the tighter limit, also for a grant that is given now.
    let hour = BootNs(3_600_000_000_000);
    assert!(vault.policy().is_over(BootNs(0), hour));

    let again = protection
        .give_again(&vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    protection.add_entry(&mut vault, &entry(6), again).unwrap();
    assert!(!vault.note_is_due());
    let on_disk = by_entry(&mut protection, 6).unwrap().vault;
    assert_eq!(on_disk.policy(), verdict.next().unwrap());
}

/// A verdict over a policy that a person changed meanwhile: the wish is judged
/// again, and its lock neither gets lost nor comes twice.
#[test]
fn a_lock_judged_over_an_earlier_policy_still_locks_once() {
    let (_, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let wish = Wish {
        rev: 1,
        hard_s: Some(3_600),
        lock_ms: Some(UtcMs(900)),
        ..Wish::default()
    };
    let verdict = judge(vault.policy(), Some(&wish), TIMES);
    let tighter = Limits {
        idle_s: 60,
        ..Limits::FIRST
    };
    protection.set_limits(&mut vault, tighter, None).unwrap();
    let (locks, _, written) = parts(protection.note(&mut vault, &verdict));
    assert!(locks);
    assert!(matches!(refused(written), VaultError::MovedOn));

    let verdict = judge(vault.policy(), Some(&wish), TIMES);
    assert!(!verdict.locks());
    parts(protection.note(&mut vault, &verdict)).2.unwrap();
    let on_disk = by_entry(&mut protection, 4).unwrap().vault;
    assert_eq!(
        on_disk.policy().limits(),
        Limits {
            idle_s: 60,
            hard_s: 3_600,
        }
    );
    assert_eq!(
        (on_disk.policy().wish(), on_disk.policy().lock_seen_ms()),
        (1, UtcMs(900))
    );
}

/// The same for a cut-off: it locks, and the vault knows it, written or not.
#[test]
fn a_cut_off_that_cannot_be_noted_locks_all_the_same() {
    let (world, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    protection
        .enrol(&mut vault, EnrolmentId([1; 16]), None)
        .unwrap();
    world.trouble(2, Trouble::NoSpace);
    let mut cut_off =
        |vault: &mut Vault| cut_parts(protection.cut_off(vault, EnrolmentId([1; 16]), 7));
    let (locks, written) = cut_off(&mut vault);
    assert!(locks && written.is_err());
    assert_eq!(vault.policy().cut(), Some(7));
    // Heard of again it locks nothing, and is written now.
    let (locks, written) = cut_off(&mut vault);
    assert!(!locks && written.is_ok());
    assert!(!vault.note_is_due() && world.is_kept());
    let on_disk = by_entry(&mut protection, 4).unwrap().vault;
    assert_eq!(on_disk.policy().cut(), Some(7));
}

/// Still no room when it is heard of again: that is said, and not "written".
#[test]
fn a_cut_off_that_is_still_owed_says_so() {
    let (world, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let enrolment = EnrolmentId([1; 16]);
    protection.enrol(&mut vault, enrolment, None).unwrap();
    for new in [true, false, false] {
        world.trouble(2, Trouble::NoSpace);
        let (locks, written) = cut_parts(protection.cut_off(&mut vault, enrolment, 7));
        assert!(locks == new && written.is_err() && vault.note_is_due());
    }
}

/// Paragraph 78: a root made before a policy that is still owed does not take
/// the place of the one that owes it.
#[test]
fn a_new_root_does_not_drop_what_is_owed() {
    let (world, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let enrolment = EnrolmentId([1; 16]);
    protection.enrol(&mut vault, enrolment, None).unwrap();
    let (new_entry, new_recovery) = (entry(6), recovery(7));
    let make = |protection: &mut super::Simulated, vault: &Vault| {
        let again = protection
            .give_again(vault, &PersonKey::Entry(&entry(4)))
            .unwrap();
        protection
            .next_root(vault, &new_entry, &new_recovery, again)
            .unwrap()
    };
    let early = make(&mut protection, &vault);
    world.trouble(2, Trouble::NoSpace);
    let (locks, _) = cut_parts(protection.cut_off(&mut vault, enrolment, 7));
    assert!(locks && vault.note_is_due());

    let before = world.snapshot();
    let refusal = refused(protection.replace_root(&mut vault, early));
    assert!(matches!(refusal, VaultError::MovedOn));
    assert_eq!(world.snapshot(), before);
    let late = make(&mut protection, &vault);
    let next = protection.replace_root(&mut vault, late).unwrap().vault;
    assert_eq!(next.policy().cut(), Some(7));
}

/// A key given again is for the envelope as it stood then.
#[test]
fn a_proof_is_not_good_for_a_later_envelope() {
    let (_, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let key = entry(4);
    let early = protection
        .give_again(&vault, &PersonKey::Entry(&key))
        .unwrap();
    let limits = |idle_s| Limits {
        idle_s,
        ..Limits::FIRST
    };
    protection
        .set_limits(&mut vault, limits(600), None)
        .unwrap();
    let refusal = refused(protection.set_limits(&mut vault, limits(1_200), Some(early)));
    assert!(matches!(refusal, VaultError::KeyNeeded));
}

/// Paragraph 3 at every write, not only the first: a source that fails after
/// any number of bytes ends it, and nothing on the disk has changed.
#[test]
fn a_failing_random_source_stops_every_change() {
    type Change = fn(&mut Protection<Sim, Sim, Given>, &mut Vault) -> Result<(), VaultError>;
    fn proof(protection: &Protection<Sim, Sim, Given>, vault: &Vault) -> crate::Again {
        protection
            .give_again(vault, &PersonKey::Entry(&entry(4)))
            .unwrap()
    }
    let changes: [(usize, Change); 4] = [
        (72, |protection, vault| {
            let again = proof(protection, vault);
            protection.add_entry(vault, &entry(6), again).map(drop)
        }),
        (72, |protection, vault| {
            let again = proof(protection, vault);
            protection
                .add_recovery(vault, &recovery(7), again)
                .map(drop)
        }),
        (48 + 32 + 24, |protection, vault| {
            let draft = protection.draft_hardware(vault)?;
            let new = draft.android([1; 12], [2; 32], [3; 16]);
            let again = proof(protection, vault);
            protection.add_hardware(vault, new, again).map(drop)
        }),
        (16 + 32 + 2 * 72, |protection, vault| {
            let again = proof(protection, vault);
            let (entry, recovery) = (entry(6), recovery(7));
            let new = protection.next_root(vault, &entry, &recovery, again)?;
            protection.replace_root(vault, new).map(drop)
        }),
    ];
    for (at, (needed, change)) in changes.into_iter().enumerate() {
        for bytes in 0..=needed {
            let (world, _, unlocked) = protected_on(Platform::Android);
            let mut vault = unlocked.vault;
            let before = world.snapshot();
            let mut source = vec![0; bytes];
            crate::Random::fill(&mut Dice(5), &mut source).unwrap();
            let [envelopes, latches] = world.folders();
            let folders = Folders { envelopes, latches };
            let mut protection = Protection::with_random(Platform::Android, folders, Given(source));
            let result = change(&mut protection, &mut vault);
            if bytes == needed {
                result.unwrap();
            } else {
                assert!(
                    matches!(refused(result), VaultError::Random(_)),
                    "{at} {bytes}"
                );
                assert_eq!(world.snapshot(), before);
            }
        }
    }
    for bytes in 0..32 {
        assert!(crate::EntryKey::generate_with(&mut Given(vec![1; bytes])).is_err());
        assert!(crate::RecoveryKey::generate_with(&mut Given(vec![1; bytes])).is_err());
    }
}

/// A second try after a full disk draws its own id, salt and nonce.
#[test]
fn a_second_try_uses_nothing_of_the_first() {
    let (world, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let mut drawn = Vec::new();
    // The unfinished file is what the first try wrote: keep it by a kill.
    for (step, trouble) in [(4, Trouble::Kill), (usize::MAX, Trouble::NoSpace)] {
        world.trouble(step, trouble);
        let again = protection
            .give_again(&vault, &PersonKey::Entry(&entry(4)))
            .unwrap();
        let _ = protection.add_entry(&mut vault, &entry(6), again);
        world.restart();
        let name = match trouble {
            Trouble::Kill => "envelope.new",
            Trouble::NoSpace => "envelope",
        };
        let bytes = world.snapshot()[0][name].clone();
        let written = Envelope::parse(&bytes, Platform::Linux).unwrap();
        assert_eq!(written.slots.len(), 3);
        let slot = &written.slots[1];
        drawn.push((slot.head.id, slot.head.salt, slot.nonce));
    }
    let (one, other) = (&drawn[0], &drawn[1]);
    assert!(one.0 != other.0 && one.1 != other.1 && one.2 != other.2);
}

/// Two failures in a row: the first try did arrive, unsynced, and the decision
/// after it was not in it. It stays owed, and `mend` writes it.
#[test]
fn a_later_decision_is_not_lost_when_an_earlier_try_arrives() {
    let lock = Wish {
        rev: 1,
        idle_s: Some(600),
        lock_ms: Some(UtcMs(900)),
        ..Wish::default()
    };
    let tighter = Wish {
        rev: 2,
        hard_s: Some(3_600),
        lock_ms: Some(UtcMs(950)),
        ..Wish::default()
    };
    let enrolment = EnrolmentId([1; 16]);
    type Act<'a> = &'a dyn Fn(&mut super::Simulated, &mut Vault) -> bool;
    let first_note: Act = &|protection, vault| {
        let verdict = judge(vault.policy(), Some(&lock), TIMES);
        parts(protection.note(vault, &verdict)).2.is_ok()
    };
    // Not owed when it fails, and still it may arrive.
    let first_limits: Act = &|protection, vault| {
        let limits = Limits {
            idle_s: 600,
            ..Limits::FIRST
        };
        protection.set_limits(vault, limits, None).is_ok()
    };
    let then_cut: Act = &|protection, vault| {
        let (locks, written) = cut_parts(protection.cut_off(vault, enrolment, 7));
        assert!(locks);
        written.is_ok()
    };
    let then_note: Act = &|protection, vault| {
        let verdict = judge(vault.policy(), Some(&tighter), TIMES);
        let (locks, _, written) = parts(protection.note(vault, &verdict));
        assert!(locks);
        written.is_ok()
    };
    for (one, first) in [first_note, first_limits].into_iter().enumerate() {
        for (two, then) in [then_cut, then_note].into_iter().enumerate() {
            // The second try fails too: not at all, before its rename, and
            // while it makes the first one last.
            for again in [None, Some(0), Some(1), Some(8), Some(20)] {
                let (world, mut protection, unlocked) = protected();
                let mut vault = unlocked.vault;
                protection.enrol(&mut vault, enrolment, None).unwrap();
                world.trouble(11, Trouble::NoSpace);
                assert!(!first(&mut protection, &mut vault));
                world.trouble(again.unwrap_or(usize::MAX), Trouble::NoSpace);
                let _ = then(&mut protection, &mut vault);
                let holds = |policy: &crate::Policy| {
                    let what = format!("{one} {two} {again:?} {policy:?}");
                    match two {
                        0 => assert_eq!(policy.cut(), Some(7), "{what}"),
                        _ => {
                            assert_eq!(policy.limits().hard_s, 3_600, "{what}");
                            assert_eq!(policy.lock_seen_ms(), UtcMs(950), "{what}");
                        }
                    }
                };
                holds(vault.policy());
                world.no_trouble();
                protection.mend(&mut vault).unwrap();
                assert!(!vault.note_is_due() && world.is_kept());
                holds(vault.policy());
                // The first one had arrived, so it holds as well.
                assert_eq!(vault.policy().limits().idle_s, 600);
                let on_disk = by_entry(&mut protection, 4).unwrap().vault;
                assert_eq!(on_disk.policy(), vault.policy());
            }
        }
    }
}

/// Any run of decisions with failures at any step: nothing that locked, cut
/// off or tightened is ever forgotten, and at last all of it is on the disk.
#[test]
fn no_run_of_failures_loses_a_decision() {
    for seed in 0..300 {
        let mut dice = Dice(seed);
        let (world, mut protection, unlocked) = protected();
        let mut vault = unlocked.vault;
        let enrolment = EnrolmentId([1; 16]);
        protection.enrol(&mut vault, enrolment, None).unwrap();
        let mut decided = *vault.policy();
        for round in 1..=12 {
            let step = dice.pick(&[usize::MAX, 0, 1, 5, 8, 11, 11, 11, 12, 13, 18, 23]);
            world.trouble(step, Trouble::NoSpace);
            let now = decided.limits;
            match dice.below(5) {
                0 => {
                    let new = round > decided.cut;
                    let (locks, _) = cut_parts(protection.cut_off(&mut vault, enrolment, round));
                    assert_eq!(locks, new, "{seed} {round}");
                    decided.cut = decided.cut.max(round);
                }
                1 => {
                    let limits = Limits {
                        idle_s: now.idle_s - 1,
                        ..vault.policy().limits()
                    };
                    if protection.set_limits(&mut vault, limits, None).is_ok() {
                        decided.limits = limits;
                    }
                }
                2 => drop(protection.mend(&mut vault)),
                _ => {
                    let wish = Wish {
                        rev: vault.policy().wish() + 1,
                        idle_s: (dice.below(2) == 0).then_some(now.idle_s - 1),
                        hard_s: (dice.below(2) == 0).then_some(now.hard_s - 1),
                        lock_ms: Some(UtcMs(500 + round)),
                    };
                    let verdict = judge(vault.policy(), Some(&wish), TIMES);
                    assert!(verdict.locks(), "{seed} {round}");
                    let (locks, ..) = parts(protection.note(&mut vault, &verdict));
                    assert!(locks, "{seed} {round}");
                    let next = verdict.next().unwrap();
                    (decided.wish, decided.lock_seen_ms) = (next.wish, next.lock_seen_ms);
                    decided.limits = next.limits;
                }
            }
            let holds = |policy: &crate::Policy| {
                policy.cut >= decided.cut
                    && policy.wish >= decided.wish
                    && policy.lock_seen_ms >= decided.lock_seen_ms
                    && !policy.limits.looser_than(decided.limits)
            };
            assert!(holds(vault.policy()), "{seed} {round}");
            if round % 4 == 0 {
                world.no_trouble();
                protection.mend(&mut vault).unwrap();
                assert!(!vault.note_is_due(), "{seed} {round}");
                // Whatever a power cut leaves now says the same. An unfinished
                // file may come and go with it: nobody reads one.
                for ending in world.endings() {
                    let left = World::of(&ending);
                    let mut later = super::protection(&left, Platform::Linux, 9);
                    let on_disk = by_entry(&mut later, 4).unwrap().vault;
                    assert!(holds(on_disk.policy()), "{seed} {round}");
                    assert_eq!(on_disk.policy(), vault.policy());
                }
            }
        }
    }
}

/// A change that failed and did arrive, with nothing owed: whoever mends is
/// told what stands on the disk, and it lasts.
#[test]
fn mending_takes_over_what_arrived_although_nothing_is_owed() {
    let (world, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let limits = Limits {
        idle_s: 600,
        ..Limits::FIRST
    };
    world.trouble(11, Trouble::NoSpace);
    assert!(protection.set_limits(&mut vault, limits, None).is_err());
    assert!(!vault.note_is_due() && !world.is_kept());
    protection.mend(&mut vault).unwrap();
    assert_eq!((vault.seq(), vault.policy().limits()), (2, limits));
    assert!(world.is_kept());
}

/// A key given again is asked over the envelope that this vault knows, not over
/// one that somebody wrote since.
#[test]
fn no_proof_is_given_over_an_envelope_that_moved_on() {
    let (_, mut protection, unlocked) = protected();
    let behind = by_entry(&mut protection, 4).unwrap().vault;
    let mut ahead = unlocked.vault;
    let limits = Limits {
        idle_s: 600,
        ..Limits::FIRST
    };
    protection.set_limits(&mut ahead, limits, None).unwrap();
    let key = entry(4);
    let refusal = refused(protection.give_again(&behind, &PersonKey::Entry(&key)));
    assert!(matches!(refusal, VaultError::MovedOn));
    assert!(protection
        .give_again(&ahead, &PersonKey::Entry(&key))
        .is_ok());
}

/// An envelope that cannot be read is named, also where the latch is written.
#[test]
fn an_unreadable_envelope_is_named_by_whoever_needs_it() {
    let (world, mut protection, _) = protected();
    world.take_away(1, "latch");
    world.trouble(6, Trouble::NoSpace);
    let mut vault = by_entry(&mut protection, 4).unwrap().vault;
    assert!(vault.latch_is_due());
    world.no_trouble();
    world.cannot_read(0, "envelope");
    let refusal = refused(protection.mend(&mut vault));
    assert!(refusal.to_string().contains("'envelope'"));
    assert!(matches!(
        refusal,
        VaultError::Unreadable {
            file: "envelope",
            ..
        }
    ));
    assert!(vault.latch_is_due());
}
