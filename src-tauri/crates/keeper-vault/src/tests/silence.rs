//! Paragraph 35: no secret can be copied or printed, and no refusal holds one.

use std::fmt::{Debug, Display};

use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use static_assertions::assert_not_impl_any;

use super::{by_entry, by_recovery, entry, protected, recovery, refused};
use crate::pair::PairKey;
use crate::secret::Secret;
use crate::{
    Again, CacheNameKey, DatabaseKey, EntryKey, FolderPassword, GrantKey, Granted, HardwareDraft,
    HardwareKey, JournalKey, Limits, NewHardware, NewRoot, PersonKey, Presence, Reading,
    RecoveryKey, Reseal, RootInHand, SealingKey, SingleKey, Unlocked, Vault,
};

assert_not_impl_any!(Secret: Clone, Debug, Display);
assert_not_impl_any!(EntryKey: Clone, Debug, Display);
assert_not_impl_any!(RecoveryKey: Clone, Debug, Display);
assert_not_impl_any!(HardwareKey: Clone, Debug, Display);
assert_not_impl_any!(PersonKey<'_>: Clone, Debug, Display);
assert_not_impl_any!(Reseal<'_>: Clone, Debug, Display);
assert_not_impl_any!(Vault: Clone, Debug, Display);
assert_not_impl_any!(Unlocked: Clone, Debug, Display);
assert_not_impl_any!(NewRoot<'_>: Clone, Debug, Display);
assert_not_impl_any!(HardwareDraft: Clone, Debug, Display);
assert_not_impl_any!(NewHardware: Clone, Debug, Display);
assert_not_impl_any!(DatabaseKey: Clone, Debug, Display);
assert_not_impl_any!(SealingKey: Clone, Debug, Display);
assert_not_impl_any!(FolderPassword: Clone, Debug, Display);
assert_not_impl_any!(PairKey: Clone, Debug, Display);
assert_not_impl_any!(JournalKey: Clone, Debug, Display);
assert_not_impl_any!(CacheNameKey: Clone, Debug, Display);
assert_not_impl_any!(GrantKey: Clone, Debug, Display);
assert_not_impl_any!(RootInHand: Clone, Debug, Display);
assert_not_impl_any!(SingleKey: Clone, Debug, Display);
assert_not_impl_any!(Reading: Clone, Debug, Display);
// Each of these is good for one act.
assert_not_impl_any!(Presence: Clone, Debug, Display);
assert_not_impl_any!(Again: Clone, Debug, Display);
assert_not_impl_any!(Granted: Clone, Debug, Display);

#[test]
fn a_refusal_holds_no_byte_of_a_key() {
    let (world, mut protection, unlocked) = protected();
    let mut vault = unlocked.vault;
    let mut said = Vec::new();
    let mut hear = |error: &dyn std::error::Error| {
        said.push(format!("{error} {error:?}"));
    };
    hear(&refused(by_entry(&mut protection, 0xab)));
    hear(&refused(by_recovery(&mut protection, 0xab)));
    let looser = Limits {
        idle_s: 3_600,
        hard_s: 3_600,
    };
    hear(&refused(protection.set_limits(&mut vault, looser, None)));
    let again = protection
        .give_again(&vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    hear(&refused(protection.add_entry(&mut vault, &entry(5), again)));
    let mistyped = recovery(0xab).ungrouped().replace('V', "W");
    hear(&refused(RecoveryKey::read(&mistyped)));
    let cut = &entry(0xab).text()[1..];
    hear(&refused(EntryKey::read(cut)));
    world.put(1, "latch", b"KLAT");
    hear(&refused(by_entry(&mut protection, 4)));
    world.put(0, "envelope", b"KENV");
    hear(&refused(by_entry(&mut protection, 4)));
    assert_eq!(said.len(), 8);

    let database = vault.database_key().unwrap();
    let keys = [
        &[4; 32],
        &[5; 32],
        &[0xab; 32],
        vault.root.expose(),
        database.0.expose(),
    ];
    for told in said {
        for key in keys {
            // Any four bytes in a row, in each way they could be written.
            for part in key.chunks(4) {
                let hex = HEXLOWER.encode(part);
                let numbers = format!("{}, {}, {}", part[0], part[1], part[2]);
                assert!(!told.to_lowercase().contains(&hex), "{told}");
                assert!(!told.contains(&numbers), "{told}");
            }
            assert!(!told.contains(&BASE64URL_NOPAD.encode(&key[..6])), "{told}");
        }
        for text in [&mistyped[..6], &cut[..6]] {
            assert!(!told.contains(text), "{told}");
        }
    }
}

/// A wrong key says the same whichever it was, and as much as a damaged slot.
#[test]
fn a_refusal_does_not_say_which_key_was_wrong() {
    let (world, mut protection, unlocked) = protected();
    let whole = world.snapshot()[0]["envelope"].clone();
    drop(unlocked);
    let mut said = vec![
        refused(by_entry(&mut protection, 6)).to_string(),
        refused(by_recovery(&mut protection, 6)).to_string(),
    ];
    let mut damaged = whole;
    damaged[47 + 80] ^= 1;
    world.put(0, "envelope", &damaged);
    said.push(refused(by_entry(&mut protection, 4)).to_string());
    said.dedup();
    assert_eq!(said, ["this key opens nothing here"]);
}
