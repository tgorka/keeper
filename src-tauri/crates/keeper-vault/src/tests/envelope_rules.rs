//! What an envelope may look like (paragraphs 10, 11, 17, 18 and 36 to 43).

use data_encoding::HEXLOWER;

use super::{entry, recovery, refused, Dice};
use crate::envelope::{Header, Slot, SlotHead, SlotId};
use crate::policy::Policy;
use crate::secret::{PersonKey, Secret};
use crate::{Envelope, FormatError, Kind, Platform, VaultError};

const HEADER: Header = Header {
    installation: [1; 16],
    root: [2; 16],
    generation: 1,
};
const KINDS: [Kind; 3] = [Kind::Entry, Kind::Hardware, Kind::Recovery];

/// The generator of P-256 and its double, uncompressed: two points of the curve.
pub(super) const POINT: &str = "046b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c2964fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5";
pub(super) const DOUBLE: &str = "047cf27b188d034f7e8a52380304b51ac3c08969e277f21b35a60b48fc4766997807775510db8ed040293d9ac69f7430dbba7dade63ce982299e04b79d227873d1";

pub(super) fn point(hex: &str) -> [u8; 65] {
    HEXLOWER.decode(hex.as_bytes()).unwrap().try_into().unwrap()
}

fn root() -> Secret {
    Secret::copied(&[3; 32])
}

pub(super) fn android() -> Vec<u8> {
    [vec![1], vec![0x34; 12], vec![0x35; 32], vec![0x36; 16]].concat()
}

pub(super) fn apple() -> Vec<u8> {
    [vec![2], point(POINT).to_vec(), point(DOUBLE).to_vec()].concat()
}

/// A slot whose id, salt and nonce are made of one byte.
fn slot(kind: Kind, mark: u8) -> Slot {
    slot_with(kind, mark, android())
}

fn slot_with(kind: Kind, mark: u8, descriptor: Vec<u8>) -> Slot {
    let head = SlotHead {
        kind,
        id: SlotId([mark; 16]),
        salt: [mark; 32],
    };
    let descriptor = match kind {
        Kind::Hardware => descriptor,
        Kind::Entry | Kind::Recovery => Vec::new(),
    };
    let way = Secret::copied(&[mark; 32]);
    Slot::wrap(
        &HEADER,
        head,
        descriptor,
        &way,
        &root(),
        &mut super::Given(vec![mark; 24]),
    )
    .unwrap()
}

fn made(slots: &[Slot], seq: u64, policy: &Policy) -> Result<Envelope, VaultError> {
    Envelope::make(Platform::Android, HEADER, slots, seq, policy, &root())
}

#[test]
fn the_ways_in_stand_in_one_order_and_one_kind_may_be_doubled() {
    let allowed = ["PR", "PPR", "PRR", "PHR", "PPHR", "PHHR", "PHRR"];
    let mut seen = 0;
    for length in 0..=5 {
        for case in 0..3_usize.pow(length) {
            let kinds: Vec<_> = (0..length).map(|at| case / 3_usize.pow(at) % 3).collect();
            let name: String = kinds.iter().map(|at| ["P", "H", "R"][*at]).collect();
            let slots: Vec<_> = (0_u8..)
                .zip(&kinds)
                .map(|(mark, at)| slot(KINDS[*at], mark + 10))
                .collect();
            let made = made(&slots, 1, &Policy::FIRST);
            assert_eq!(made.is_ok(), allowed.contains(&name.as_str()), "{name}");
            seen += usize::from(made.is_ok());
        }
    }
    assert_eq!(seen, allowed.len());
}

#[test]
fn no_slot_id_salt_or_nonce_stands_twice() {
    let (one, other) = (slot(Kind::Entry, 10), slot(Kind::Recovery, 11));
    assert!(made(&[one.clone(), other.clone()], 1, &Policy::FIRST).is_ok());
    let repeats: [fn(&Slot, &mut Slot); 3] = [
        |one, other| other.head.id = one.head.id,
        |one, other| other.head.salt = one.head.salt,
        |one, other| other.nonce = one.nonce,
    ];
    for repeat in repeats {
        let mut other = other.clone();
        repeat(&one, &mut other);
        let refusal = refused(made(&[one.clone(), other], 1, &Policy::FIRST));
        assert!(matches!(
            refusal,
            VaultError::Format(FormatError::Malformed)
        ));
    }
}

/// A random source that got stuck gives one value twice: nothing is made.
#[test]
fn a_stuck_random_source_makes_no_envelope() {
    let world = super::World::default();
    let [envelopes, latches] = world.folders();
    let stuck = super::Given(vec![7; 1_000]);
    let mut protection = {
        let folders = crate::Folders { envelopes, latches };
        crate::Protection::with_random(Platform::Linux, folders, stuck)
    };
    let refusal = refused(protection.create(&entry(4), &recovery(5), false));
    assert!(matches!(
        refusal,
        VaultError::Format(FormatError::Malformed)
    ));
    assert_eq!(world.snapshot(), super::disk::Snapshot::default());
}

#[test]
fn counters_limits_and_pairing_are_checked_when_read() {
    let slots = [slot(Kind::Entry, 10), slot(Kind::Recovery, 11)];
    let policy = |change: fn(&mut Policy)| {
        let mut policy = Policy::FIRST;
        change(&mut policy);
        policy
    };
    for seq in [0, u64::MAX] {
        assert!(made(&slots, seq, &Policy::FIRST).is_err(), "{seq}");
    }
    assert!(made(&slots, u64::MAX - 1, &Policy::FIRST).is_ok());
    let refused: [fn(&mut Policy); 7] = [
        |policy| policy.rev = 0,
        |policy| policy.rev = u64::MAX,
        |policy| policy.limits.idle_s = 59,
        |policy| policy.limits.idle_s = 3_601,
        |policy| policy.limits.hard_s = 3_599,
        |policy| policy.limits.hard_s = 604_801,
        |policy| policy.cut = 1,
    ];
    for change in refused {
        assert!(made(&slots, 1, &policy(change)).is_err());
    }
    let accepted: [fn(&mut Policy); 4] = [
        |policy| policy.limits.idle_s = 60,
        |policy| policy.limits.hard_s = 604_800,
        |policy| policy.enrolment = [9; 16],
        |policy| (policy.enrolment, policy.cut) = ([9; 16], 1),
    ];
    for change in accepted {
        assert!(made(&slots, 1, &policy(change)).is_ok());
    }

    for generation in [0, u64::MAX] {
        let mut bytes = made(&slots, 1, &Policy::FIRST).unwrap().bytes().to_vec();
        bytes[38..46].copy_from_slice(&u64::to_be_bytes(generation));
        assert!(Envelope::parse(&bytes, Platform::Android).is_err());
    }
}

/// Paragraph 40: a platform takes its own hardware and no other's, also while
/// a way in is being changed.
#[test]
fn a_platform_takes_its_own_hardware_alone() {
    let envelope = |descriptor: Vec<u8>, platform| {
        let slots = [
            slot(Kind::Entry, 10),
            slot_with(Kind::Hardware, 11, descriptor),
            slot(Kind::Recovery, 12),
        ];
        Envelope::make(platform, HEADER, &slots, 1, &Policy::FIRST, &root())
    };
    let own = [(android(), Platform::Android), (apple(), Platform::Ios)];
    for (descriptor, home) in own {
        let whole = envelope(descriptor, home).ok().unwrap();
        for platform in [
            Platform::Linux,
            Platform::MacOs,
            Platform::Android,
            Platform::Ios,
        ] {
            let read = Envelope::parse(whole.bytes(), platform);
            if platform == home {
                assert!(read.is_ok());
            } else {
                assert_eq!(refused(read), FormatError::OtherPlatform);
            }
        }
    }
    let mixed = [
        slot(Kind::Entry, 10),
        slot_with(Kind::Hardware, 11, android()),
        slot_with(Kind::Hardware, 12, apple()),
        slot(Kind::Recovery, 13),
    ];
    assert!(made(&mixed, 1, &Policy::FIRST).is_err());
}

#[test]
fn a_descriptor_is_whole_and_its_points_lie_on_the_curve() {
    let refusal = |descriptor: Vec<u8>, platform| {
        let slots = [
            slot(Kind::Entry, 10),
            slot_with(Kind::Hardware, 11, descriptor),
            slot(Kind::Recovery, 12),
        ];
        Envelope::make(platform, HEADER, &slots, 1, &Policy::FIRST, &root()).err()
    };
    assert!(refusal(android(), Platform::Android).is_none());
    assert!(refusal(apple(), Platform::Ios).is_none());

    for descriptor in [android(), apple()] {
        let platform = match descriptor[0] {
            1 => Platform::Android,
            _ => Platform::Ios,
        };
        for length in 0..descriptor.len() {
            assert!(refusal(descriptor[..length].to_vec(), platform).is_some());
        }
        let mut longer = descriptor.clone();
        longer.push(0);
        assert!(refusal(longer, platform).is_some());
        for unknown in [0, 3, 255] {
            let mut other = descriptor.clone();
            other[0] = unknown;
            assert!(refusal(other, platform).is_some());
        }
    }
    // Compressed, hybrid and infinite forms, a point beside the curve, and a
    // coordinate above the field.
    let changes: [fn(&mut [u8]); 6] = [
        |point| point[0] = 2,
        |point| point[0] = 6,
        |point| point.fill(0),
        |point| point[64] ^= 1,
        |point| point[1] ^= 1,
        |point| point[1..33].fill(0xff),
    ];
    for change in changes {
        for at in [1, 66] {
            let mut other = apple();
            change(&mut other[at..at + 65]);
            assert!(refusal(other, Platform::Ios).is_some());
        }
    }
}

#[test]
fn a_password_entry_or_a_recovery_key_describes_nothing() {
    for kind in [Kind::Entry, Kind::Recovery] {
        let mut slots = [slot(Kind::Entry, 10), slot(Kind::Recovery, 11)];
        let at = usize::from(kind == Kind::Recovery);
        slots[at].descriptor = vec![0];
        assert!(made(&slots, 1, &Policy::FIRST).is_err());
    }
}

/// Paragraph 31: a slot of another root or installation opens nothing here,
/// although the envelope around it is whole.
#[test]
fn a_slot_of_another_root_opens_nothing_here() {
    let mut dice = Dice(1);
    let foreign = [
        Header {
            installation: [9; 16],
            ..HEADER
        },
        Header {
            root: [9; 16],
            ..HEADER
        },
        Header {
            generation: 2,
            ..HEADER
        },
    ];
    for header in foreign {
        let head = SlotHead::fresh(Kind::Entry, &mut dice).unwrap();
        let way = entry(4);
        let moved = Slot::wrap(&header, head, Vec::new(), &way.0, &root(), &mut dice).unwrap();
        assert!(moved.unwrap(&header, &way.0).is_some());
        let envelope = made(&[moved, slot(Kind::Recovery, 11)], 1, &Policy::FIRST).unwrap();
        assert!(envelope.open(&PersonKey::Entry(&way)).is_none());
    }
}

/// Paragraph 39: of two of one kind either opens, and each says which it was.
#[test]
fn of_two_ways_of_one_kind_either_opens() {
    let slots = [
        slot(Kind::Entry, 10),
        slot(Kind::Entry, 11),
        slot(Kind::Recovery, 12),
    ];
    let envelope = made(&slots, 1, &Policy::FIRST).unwrap();
    for mark in [10, 11] {
        let (id, opened) = envelope.open(&PersonKey::Entry(&entry(mark))).unwrap();
        assert_eq!(id, SlotId([mark; 16]));
        assert!(opened.same(&root()));
    }
    // A key is tried for its own kind alone.
    assert!(envelope.open(&PersonKey::Entry(&entry(12))).is_none());
    assert!(envelope.open(&PersonKey::Recovery(&recovery(12))).is_some());
}

/// Paragraph 39: the newer is tried first. Only one secret in both slots shows
/// it; no change that this crate makes leads there.
#[test]
fn the_newer_of_two_ways_is_tried_first() {
    let mut dice = Dice(1);
    let way = entry(4);
    let mut wrapped = |mark| {
        let head = SlotHead {
            kind: Kind::Entry,
            id: SlotId([mark; 16]),
            salt: [mark; 32],
        };
        Slot::wrap(&HEADER, head, Vec::new(), &way.0, &root(), &mut dice).unwrap()
    };
    let slots = [wrapped(10), wrapped(11), slot(Kind::Recovery, 12)];
    let envelope = made(&slots, 1, &Policy::FIRST).unwrap();
    let (id, _) = envelope.open(&PersonKey::Entry(&way)).unwrap();
    assert_eq!(id, SlotId([11; 16]));
}

/// What another version wrote may be longer than this one reads, and is still
/// not damaged: its version is looked at first.
#[test]
fn a_longer_envelope_of_another_version_is_not_damaged() {
    let slots = [slot(Kind::Entry, 10), slot(Kind::Recovery, 11)];
    let mut long = made(&slots, 1, &Policy::FIRST).unwrap().bytes().to_vec();
    long.resize(65_537, 0);
    let read = |bytes: &[u8]| refused(Envelope::parse(bytes, Platform::Android));
    assert_eq!(read(&long), FormatError::Malformed);
    for version in [4, 5] {
        let mut other = long.clone();
        other[version] = 2;
        assert_eq!(read(&other), FormatError::Unknown);
    }
}
