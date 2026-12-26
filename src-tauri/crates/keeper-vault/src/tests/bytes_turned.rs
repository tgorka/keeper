//! Paragraph 30: every input cut at every length, one byte more, each length
//! field at its limits, and each bit turned.

use super::envelope_rules::{point, DOUBLE, POINT};
use super::{entry, protected_on, protection, recovery, Dice, World};
use crate::pair::{Directory, Phase};
use crate::PersonKey;
use crate::{
    BootId, BootNs, Envelope, FolderId, Grant, GrantKey, Moment, Name, Platform, Purpose, Recovery,
    VaultError,
};

/// Every shorter piece, and one byte more.
fn cuts(whole: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    let longer = [0, 0xff].map(|more| [whole, &[more][..]].concat());
    (0..whole.len())
        .map(|length| whole[..length].to_vec())
        .chain(longer)
}

fn turned(whole: &[u8]) -> impl Iterator<Item = (usize, Vec<u8>)> + '_ {
    (0..whole.len() * 8).map(|bit| {
        let mut bytes = whole.to_vec();
        bytes[bit / 8] ^= 0x80 >> (bit % 8);
        (bit, bytes)
    })
}

/// An envelope and a latch of each platform, with hardware where there is some.
fn worlds() -> Vec<(Platform, World)> {
    [
        Platform::Linux,
        Platform::MacOs,
        Platform::Android,
        Platform::Ios,
    ]
    .into_iter()
    .map(|platform| {
        let (world, mut protection, unlocked) = protected_on(platform);
        let mut vault = unlocked.vault;
        if let Ok(draft) = protection.draft_hardware(&vault) {
            let new = match platform {
                Platform::Android => draft.android([1; 12], [2; 32], [3; 16]),
                _ => draft.apple(point(POINT), point(DOUBLE), &[4; 32]).unwrap(),
            };
            let again = protection
                .give_again(&vault, &PersonKey::Entry(&entry(4)))
                .unwrap();
            protection.add_hardware(&mut vault, new, again).unwrap();
        }
        (platform, world)
    })
    .collect()
}

/// Neither way in opens it, and nothing on the disk changes.
fn stays_shut(world: &World, platform: Platform) -> [VaultError; 2] {
    let before = world.snapshot();
    let mut protection = protection(world, platform, 9);
    let refusals = [
        super::refused(super::by_entry(&mut protection, 4)),
        super::refused(super::by_recovery(&mut protection, 5)),
    ];
    assert_eq!(world.snapshot(), before);
    refusals
}

#[test]
fn an_envelope_that_was_cut_or_grew_is_refused() {
    for (platform, world) in worlds() {
        let whole = world.snapshot()[0]["envelope"].clone();
        for piece in cuts(&whole) {
            assert!(Envelope::parse(&piece, platform).is_err());
        }
        assert!(Envelope::parse(&vec![0; 65_537], platform).is_err());
        world.put(0, "envelope", &whole[..whole.len() - 1]);
        for refusal in stays_shut(&world, platform) {
            assert!(matches!(
                refusal,
                VaultError::Recovery(Recovery::EnvelopeDamaged)
            ));
        }
    }
}

fn any_bit_turned(at: usize) {
    let (platform, world) = worlds().remove(at);
    let whole = world.snapshot()[0]["envelope"].clone();
    for (_, bytes) in turned(&whole) {
        world.put(0, "envelope", &bytes);
        stays_shut(&world, platform);
    }
    world.put(0, "envelope", &whole);
    assert!(super::by_entry(&mut protection(&world, platform, 9), 4).is_ok());
}

#[test]
fn an_envelope_with_any_bit_turned_opens_to_nobody_on_linux() {
    any_bit_turned(0);
}

#[test]
fn an_envelope_with_any_bit_turned_opens_to_nobody_on_android() {
    any_bit_turned(2);
}

#[test]
fn an_envelope_with_any_bit_turned_opens_to_nobody_on_an_iphone() {
    any_bit_turned(3);
}

#[test]
fn a_latch_that_was_cut_grew_or_turned_calls_for_recovery() {
    let (_, world) = worlds().remove(0);
    let whole = world.snapshot()[1]["latch"].clone();
    assert_eq!(whole.len(), 91);
    let turned = turned(&whole).map(|(_, bytes)| bytes);
    for bytes in cuts(&whole).chain(turned) {
        world.put(1, "latch", &bytes);
        for refusal in stays_shut(&world, Platform::Linux) {
            assert!(matches!(
                refusal,
                VaultError::Recovery(Recovery::LatchDiffers)
                    | VaultError::OtherVersion { file: "latch" }
            ));
        }
    }
}

/// Each length and each count at its limits and beside its value.
#[test]
fn a_length_at_its_limits_is_refused() {
    let (_, world) = worlds().remove(0);
    let whole = world.snapshot()[0]["envelope"].clone();
    // `n`, both descriptors, the manifest and the policy in it.
    assert_eq!(whole.len(), 46 + 1 + 2 * 125 + 4 + 68 + 32);
    let count_at = 46;
    for count in (0..=255).filter(|count| *count != whole[count_at]) {
        let mut bytes = whole.clone();
        bytes[count_at] = count;
        assert!(Envelope::parse(&bytes, Platform::Linux).is_err());
    }
    for (at, length) in [(47 + 49, 0), (47 + 125 + 49, 0), (297, 68), (309, 56)] {
        assert_eq!(whole[at..at + 4], u32::to_be_bytes(length));
        for other in lengths(length) {
            let mut bytes = whole.clone();
            bytes[at..at + 4].copy_from_slice(&other.to_be_bytes());
            assert!(Envelope::parse(&bytes, Platform::Linux).is_err());
        }
    }

    let vault = super::by_entry(&mut protection(&world, Platform::Linux, 9), 4)
        .unwrap()
        .vault;
    let key = vault.sealing_key(Purpose::State).unwrap();
    let name = Name::new("a").unwrap();
    let file = key.seal(name, b"four", &mut Dice(1)).unwrap();
    assert_eq!(file[69..73], u32::to_be_bytes(4));
    for other in lengths(4) {
        let mut bytes = file.clone();
        bytes[69..73].copy_from_slice(&other.to_be_bytes());
        assert!(key.open(name, &bytes).is_err());
    }
}

fn lengths(right: u32) -> impl Iterator<Item = u32> {
    let near = [right.wrapping_sub(1), right + 1, right << 8];
    [
        0,
        1,
        0xffff,
        1 << 26,
        (1 << 26) + 1,
        i32::MAX.unsigned_abs(),
        u32::MAX,
    ]
    .into_iter()
    .chain(near)
    .filter(move |length| *length != right)
}

#[test]
fn a_grant_that_was_cut_grew_or_turned_is_none() {
    let key = GrantKey::new(&[9; 32]);
    let grant = Grant {
        boot: [1; 16],
        slot: crate::SlotId([2; 16]),
        issued_ns: 10,
        deadline_ns: 20,
    };
    let whole = grant.seal(&key).unwrap();
    assert_eq!(Grant::read(&whole, &key), Ok(grant));
    let turned = turned(&whole).map(|(_, bytes)| bytes);
    for bytes in cuts(&whole).chain(turned) {
        assert!(Grant::read(&bytes, &key).is_err());
    }
    assert!(Grant::read(&whole, &GrantKey::new(&[8; 32])).is_err());
    let moment = Moment {
        boot: BootId([1; 16]),
        now: BootNs(10),
    };
    assert!(grant.holds(moment).is_ok());
}

#[test]
fn both_halves_of_a_pair_are_refused_when_cut_grown_or_turned() {
    let (_, world) = worlds().remove(0);
    let vault = super::by_entry(&mut protection(&world, Platform::Linux, 9), 4)
        .unwrap()
        .vault;
    let folder = FolderId([7; 16]);
    let key = vault.pair_key(folder).unwrap();
    let marker = key.marker(5).unwrap();
    assert_eq!(marker.len(), 107);
    assert!(key
        .read_marker(&marker)
        .is_ok_and(|marker| marker.day() == 5));
    let changed = turned(&marker).map(|(_, bytes)| bytes);
    for bytes in cuts(&marker).chain(changed) {
        assert!(key.read_marker(&bytes).is_err());
    }

    // The directory's half has no MAC of its own: the seal around it has. Its
    // structure alone still refuses what is no phase.
    let header = *vault.header();
    let half = Directory {
        header,
        folder,
        phase: Phase::Advancing { from: 5 },
    };
    let bytes = half.bytes().unwrap();
    assert_eq!(bytes.len(), 33);
    for piece in cuts(&bytes) {
        assert!(Directory::read(header, &piece).is_err());
    }
    for (bit, bytes) in turned(&bytes).skip(16 * 8) {
        assert!(Directory::read(header, &bytes).is_err(), "{bit}");
    }
}

#[test]
fn a_sealed_file_that_was_cut_grew_or_turned_does_not_open() {
    let (_, world) = worlds().remove(0);
    let vault = super::by_entry(&mut protection(&world, Platform::Linux, 9), 4)
        .unwrap()
        .vault;
    let key = vault.sealing_key(Purpose::Draft).unwrap();
    let name = Name::new("room/1").unwrap();
    for content in [&b""[..], b"what was typed"] {
        let file = key.seal(name, content, &mut Dice(3)).unwrap();
        assert_eq!(file.len(), 89 + content.len());
        assert!(key.open(name, &file).is_ok_and(|open| *open == content));
        let turned = turned(&file).map(|(_, bytes)| bytes);
        for bytes in cuts(&file).chain(turned) {
            assert!(key.open(name, &bytes).is_err());
        }
    }
}

/// Many turned bits, pieces moved, and plain noise: nothing panics and nothing
/// opens.
#[test]
fn no_noise_opens_anything() {
    for (platform, world) in worlds() {
        let whole = world.snapshot()[0]["envelope"].clone();
        for seed in 0..3_000 {
            let mut dice = Dice(seed);
            let mut bytes = whole.clone();
            match dice.below(4) {
                0 => {
                    for _ in 0..=dice.below(6) {
                        let at = dice.below(bytes.len());
                        bytes[at] = dice.next().to_be_bytes()[0];
                    }
                }
                1 => {
                    let (from, to) = (dice.below(bytes.len()), dice.below(bytes.len()));
                    let length = dice.below(bytes.len() - from.max(to));
                    bytes.copy_within(from..from + length, to);
                }
                2 => {
                    let at = dice.below(bytes.len());
                    let length = dice.below(bytes.len() - at);
                    bytes.drain(at..at + length);
                }
                _ => {
                    let at = 46.min(dice.below(bytes.len()));
                    for byte in &mut bytes[at..] {
                        *byte = dice.next().to_be_bytes()[0];
                    }
                }
            }
            if bytes == whole {
                continue;
            }
            let Ok(envelope) = Envelope::parse(&bytes, platform) else {
                continue;
            };
            for way in [
                PersonKey::Entry(&entry(4)),
                PersonKey::Recovery(&recovery(5)),
            ] {
                if let Some((_, root)) = envelope.open(&way) {
                    assert!(!envelope.mac_fits(&root), "seed {seed}");
                }
            }
        }
    }
}
