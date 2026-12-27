//! What an open vault gives to another program of keeper's own, and what that
//! program does with it.

use super::disk::World;
use super::{by_entry, entry, protected, protection, recovery, refused};
use crate::{
    Header, KeyName, LatchFound, Name, NoSuchKey, PersonKey, Platform, Purpose, Recovery,
    RootInHand, SingleKey, Vault, VaultError,
};

/// As it comes in from a line.
fn arrived(root: &RootInHand) -> RootInHand {
    let mut line = *root.expose();
    let root = RootInHand::take(&mut line);
    assert_eq!(line, [0; 32], "nothing is left where it came from");
    root
}

fn raw(vault: &Vault) -> String {
    vault.database_key().unwrap().raw().to_string()
}

#[test]
fn the_keeper_of_the_root_opens_what_the_person_opened() {
    let (world, mut opens, unlocked) = protected();
    let expected = raw(&unlocked.vault);
    let root = unlocked.vault.hand_over();
    let before = world.snapshot();
    let mut keeps = protection(&world, Platform::Linux, 2);
    let (vault, latch) = keeps.take_over(arrived(&root)).unwrap();
    assert_eq!((raw(&vault), latch), (expected, LatchFound::Fitting));
    assert!(vault.holds(&root) && !vault.holds(&RootInHand::take(&mut [0; 32])));
    assert_eq!(world.snapshot(), before);
    // It is a vault as any other: what a person changes, it can change.
    let mut vault = vault;
    let again = keeps
        .give_again(&vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    keeps.add_recovery(&mut vault, &recovery(6), again).unwrap();
    assert_eq!(by_entry(&mut opens, 4).unwrap().vault.seq(), 2);
}

/// It believes nobody: another root's key opens nothing, and says no more
/// than that.
#[test]
fn a_root_that_is_not_this_ones_is_refused() {
    let (world, _, _) = protected();
    let other = World::default();
    let foreign = protection(&other, Platform::Linux, 7)
        .create(&entry(4), &recovery(5), false)
        .unwrap()
        .vault
        .hand_over();
    let before = world.snapshot();
    let mut keeps = protection(&world, Platform::Linux, 2);
    for wrong in [arrived(&foreign), RootInHand::take(&mut [0; 32])] {
        let refusal = refused(keeps.take_over(wrong));
        assert!(matches!(refusal, VaultError::KeyRefused), "{refusal}");
    }
    assert_eq!(world.snapshot(), before);
}

#[test]
fn envelope_and_latch_have_to_hold_for_the_root_too() {
    let (world, mut opens, unlocked) = protected();
    let mut vault = unlocked.vault;
    let old = world.snapshot()[0]["envelope"].clone();
    let again = opens
        .give_again(&vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    opens.add_recovery(&mut vault, &recovery(6), again).unwrap();
    let new = world.snapshot()[0]["envelope"].clone();
    let latch = world.snapshot()[1]["latch"].clone();
    let root = vault.hand_over();
    let mut keeps = protection(&world, Platform::Linux, 2);

    world.put(0, "envelope", &old);
    let refusal = refused(keeps.take_over(arrived(&root)));
    assert!(matches!(
        refusal,
        VaultError::Recovery(Recovery::EnvelopeOlder)
    ));

    world.put(0, "envelope", &new);
    let mut turned = latch.clone();
    let last = turned.len() - 1;
    turned[last] ^= 1;
    world.put(1, "latch", &turned);
    let refusal = refused(keeps.take_over(arrived(&root)));
    assert!(matches!(
        refusal,
        VaultError::Recovery(Recovery::LatchDiffers)
    ));

    world.put(1, "latch", &latch);
    let (_, found) = keeps.take_over(root).unwrap();
    assert_eq!(found, LatchFound::Fitting);
}

/// The key as another program gets it: name, root and 32 bytes.
fn over_a_line(vault: &Vault, name: &KeyName) -> SingleKey {
    let key = vault.single(name).unwrap();
    let header = Header::read(&key.header().bytes()).unwrap();
    let mut line = *key.expose();
    let key = SingleKey::take(key.name().clone(), header, &mut line);
    assert_eq!(line, [0; 32], "nothing is left where it came from");
    key
}

#[test]
fn a_single_key_is_the_one_the_vault_gives() {
    let (_, _, unlocked) = protected();
    let vault = unlocked.vault;

    let database = over_a_line(&vault, &KeyName::Database).database().unwrap();
    assert_eq!(*database.raw(), *raw(&vault));

    let journal = over_a_line(&vault, &KeyName::Journal).journal().unwrap();
    let mac = vault.journal_key().unwrap().mac(b"a record").unwrap();
    assert!(journal.fits(b"a record", &mac));

    let store = KeyName::SqlcipherSalt("keeper.db".into());
    let salt = over_a_line(&vault, &store).sqlcipher_salt().unwrap();
    let name = Name::new("keeper.db").unwrap();
    assert_eq!(salt, vault.sqlcipher_salt(name).unwrap());

    for purpose in [Purpose::Queue, Purpose::State] {
        let key = over_a_line(&vault, &KeyName::Sealing(purpose));
        let key = key.sealing().unwrap();
        assert_eq!(key.purpose(), purpose);
        let ours = vault.sealing_key(purpose).unwrap();
        assert_eq!(key.key.expose(), ours.key.expose());
        assert_eq!(key.header, ours.header);
    }
}

/// A key asked for under one name is none of another kind.
#[test]
fn a_single_key_is_of_its_own_kind_alone() {
    let (_, _, unlocked) = protected();
    let vault = unlocked.vault;
    let names = [
        KeyName::Database,
        KeyName::Sealing(Purpose::State),
        KeyName::Journal,
        KeyName::SqlcipherSalt("a.db".into()),
    ];
    for (at, name) in names.iter().enumerate() {
        let kinds = [
            over_a_line(&vault, name).database().is_some(),
            over_a_line(&vault, name).sealing().is_some(),
            over_a_line(&vault, name).journal().is_some(),
            over_a_line(&vault, name).sqlcipher_salt().is_some(),
        ];
        let mut expected = [false; 4];
        expected[at] = true;
        assert_eq!(kinds, expected, "{name:?}");
    }
    // The pair's key stays with who keeps the root.
    let nameless = KeyName::SqlcipherSalt(String::new());
    for name in [nameless, KeyName::Sealing(Purpose::Pair)] {
        assert_eq!(refused(vault.single(&name)), NoSuchKey, "{name:?}");
    }
}

/// Read-only folder that refuses every write or sync operation so a test proves
/// `unwrap_read_only` writes zero bytes under every outcome.
struct ReadOnlyWrapper<F>(F);

impl<F: crate::Folder> crate::Folder for ReadOnlyWrapper<F> {
    type New = ();

    fn names(&self) -> std::io::Result<Vec<std::ffi::OsString>> {
        self.0.names()
    }

    fn read(&self, name: &str, most: usize) -> std::io::Result<Option<Vec<u8>>> {
        self.0.read(name, most)
    }

    fn create(&self, _: &str) -> std::io::Result<Self::New> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "read-only",
        ))
    }

    fn write(&self, _: &mut Self::New, _: &[u8]) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "read-only",
        ))
    }

    fn sync(&self, _: Self::New) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "read-only",
        ))
    }

    fn sync_file(&self, _: &str) -> std::io::Result<bool> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "read-only",
        ))
    }

    fn rename(&self, _: &str, _: &str) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "read-only",
        ))
    }

    fn remove(&self, _: &str) -> std::io::Result<bool> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "read-only",
        ))
    }

    fn sync_folder(&self) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "read-only",
        ))
    }
}

#[test]
fn unwrap_read_only_returns_root_without_writing_even_when_latch_is_missing_or_behind() {
    let (world, mut opens, unlocked) = protected();
    let expected = raw(&unlocked.vault);
    let [envelopes, latches] = world.folders();
    let ro = crate::Protection::new(
        Platform::Linux,
        crate::Folders {
            envelopes: ReadOnlyWrapper(envelopes),
            latches: ReadOnlyWrapper(latches),
        },
    );

    // 1. Fitting latch: both P and R unwrap cleanly without writing.
    let before = world.snapshot();
    for key in [
        PersonKey::Entry(&entry(4)),
        PersonKey::Recovery(&recovery(5)),
    ] {
        let root = ro.unwrap_read_only(&key).unwrap();
        assert!(unlocked.vault.holds(&root));
        assert_eq!(world.snapshot(), before);
    }

    // 2. Wrong P and wrong R are refused with zero writes.
    for wrong in [
        PersonKey::Entry(&entry(99)),
        PersonKey::Recovery(&recovery(99)),
    ] {
        let err = refused(ro.unwrap_read_only(&wrong));
        assert!(matches!(err, VaultError::KeyRefused), "{err}");
        assert_eq!(world.snapshot(), before);
    }

    // 3. Latch behind (envelope seq 2, latch seq 1): still unwraps read-only without writing latch.
    let latch_seq1 = world.snapshot()[1]["latch"].clone();
    let mut vault = unlocked.vault;
    let again = opens
        .give_again(&vault, &PersonKey::Entry(&entry(4)))
        .unwrap();
    opens.add_recovery(&mut vault, &recovery(6), again).unwrap();
    let env_seq2 = world.snapshot()[0]["envelope"].clone();
    world.put(1, "latch", &latch_seq1);
    let behind_snap = world.snapshot();
    let root = ro
        .unwrap_read_only(&PersonKey::Recovery(&recovery(6)))
        .unwrap();
    assert!(vault.holds(&root));
    assert_eq!(world.snapshot(), behind_snap, "latch must stay untouched");

    // 4. Missing latch: still unwraps read-only without settling or writing latch.
    world.take_away(1, "latch");
    let missing_snap = world.snapshot();
    let root = ro.unwrap_read_only(&PersonKey::Entry(&entry(4))).unwrap();
    assert!(vault.holds(&root));
    assert_eq!(world.snapshot(), missing_snap, "missing latch not created");

    // 5. Handing that root to `take_over` opens the vault and restores the latch.
    let mut keeps = protection(&world, Platform::Linux, 2);
    let (taken, found) = keeps.take_over(root).unwrap();
    assert_eq!(raw(&taken), expected);
    assert_eq!(found, LatchFound::Missing);

    // 6. Older envelope or differing latch is refused read-only.
    let latch_seq2 = world.snapshot()[1]["latch"].clone();
    world.put(0, "envelope", &before[0]["envelope"]);
    let err = refused(ro.unwrap_read_only(&PersonKey::Entry(&entry(4))));
    assert!(matches!(err, VaultError::Recovery(Recovery::EnvelopeOlder)));

    world.put(0, "envelope", &env_seq2);
    let mut corrupt_latch = latch_seq2;
    let last = corrupt_latch.len() - 1;
    corrupt_latch[last] ^= 1;
    world.put(1, "latch", &corrupt_latch);
    let err = refused(ro.unwrap_read_only(&PersonKey::Entry(&entry(4))));
    assert!(matches!(err, VaultError::Recovery(Recovery::LatchDiffers)));
}
