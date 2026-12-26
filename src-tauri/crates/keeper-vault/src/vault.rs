//! An open vault: the root key in memory, and the keys below it.

use crate::bytes::raised;
use crate::envelope::{Envelope, Header, Kind, Platform, Slot, SlotHead, SlotId};
use crate::error::{Bounds, VaultError};
use crate::keys::{
    self, CacheNameKey, DatabaseKey, FolderId, FolderPassword, JournalKey, SqlcipherSalt,
};
use crate::pair::PairKey;
use crate::policy::Policy;
use crate::random::{self, Random};
use crate::sealed::{Name, Purpose, SealingKey};
use crate::secret::{EntryKey, RecoveryKey, Secret};

/// The root key, after a way in, the envelope's MAC and the latch all held.
/// It gives the keys below it and is wiped when it is dropped.
pub struct Vault {
    pub(crate) platform: Platform,
    pub(crate) envelope: Envelope,
    pub(crate) root: Secret,
    pub(crate) latch_due: bool,
    /// A policy that holds already and could not be written yet.
    pub(crate) unwritten: Option<Policy>,
}

/// One completed unlock by a person. It makes one [`crate::Grant`].
pub struct Presence {
    pub(crate) root: [u8; 16],
}

/// The key of the password entry or the recovery key, given again now and
/// proven on the envelope as it stands on the disk. It allows one change of
/// that envelope, and none of a later one.
///
/// A change takes it, also when it is refused or cannot be written. So the
/// person gives the key again after every error: a full disk, a key that is in
/// use already ([`VaultError::KeyInUse`]), or an envelope that moved on
/// ([`VaultError::MovedOn`]), as it does with every lock that is noted.
pub struct Again {
    pub(crate) root: [u8; 16],
    pub(crate) seq: u64,
    pub(crate) slot: SlotId,
    pub(crate) kind: Kind,
}

impl Again {
    /// The way in that was proven.
    pub fn slot(&self) -> SlotId {
        self.slot
    }
}

impl Vault {
    /// The envelope as it stands on the disk, for the recovery bundle.
    pub fn envelope(&self) -> &Envelope {
        &self.envelope
    }

    pub fn header(&self) -> &Header {
        &self.envelope.header
    }

    /// The policy that holds, also while it could not be written yet.
    pub fn policy(&self) -> &Policy {
        self.unwritten.as_ref().unwrap_or(&self.envelope.policy)
    }

    /// Whether the policy could not be written yet. Every later change writes
    /// it too, and [`crate::Protection::mend`] tries it by itself.
    pub fn note_is_due(&self) -> bool {
        self.unwritten.is_some()
    }

    /// Counts the envelopes written, from 1.
    pub fn seq(&self) -> u64 {
        self.envelope.seq
    }

    /// Whether the latch could not be written yet. The next write tries again;
    /// until then the state says so.
    pub fn latch_is_due(&self) -> bool {
        self.latch_due
    }

    pub fn database_key(&self) -> Result<DatabaseKey, Bounds> {
        self.below("db", &[]).map(DatabaseKey)
    }

    pub fn sealing_key(&self, purpose: Purpose) -> Result<SealingKey, Bounds> {
        Ok(SealingKey {
            key: self.below("seal", &[purpose.word().as_bytes()])?,
            header: *self.header(),
            purpose,
        })
    }

    pub fn folder_password(&self, folder: FolderId) -> Result<FolderPassword, Bounds> {
        self.below("folder", &[&folder.0]).map(FolderPassword)
    }

    pub fn pair_key(&self, folder: FolderId) -> Result<PairKey, Bounds> {
        Ok(PairKey {
            key: self.below("pair", &[&folder.0])?,
            directory: self.sealing_key(Purpose::Pair)?,
            folder,
        })
    }

    pub fn journal_key(&self) -> Result<JournalKey, Bounds> {
        self.below("journal", &[]).map(JournalKey)
    }

    pub fn cache_name_key(&self) -> Result<CacheNameKey, Bounds> {
        self.below("cache-name", &[]).map(CacheNameKey)
    }

    /// The first 16 bytes of the derived value (paragraph 53).
    pub fn sqlcipher_salt(&self, store: Name) -> Result<SqlcipherSalt, Bounds> {
        let long = self.below("sqlcipher-salt", &[store.bytes()])?;
        let (salt, _) = long.expose().split_first_chunk().ok_or(Bounds)?;
        Ok(SqlcipherSalt(*salt))
    }

    pub(crate) fn below(&self, label: &str, rest: &[&[u8]]) -> Result<Secret, Bounds> {
        keys::below(&self.root, self.header(), label, rest)
    }

    /// The envelope after this one.
    pub(crate) fn next(&self, slots: &[Slot], policy: &Policy) -> Result<Envelope, VaultError> {
        Envelope::make(
            self.platform,
            *self.header(),
            slots,
            raised(self.seq())?,
            policy,
            &self.root,
        )
    }

    /// Whether some way in opens with this secret already.
    pub(crate) fn opens_with(&self, secret: &Secret) -> bool {
        self.envelope
            .slots
            .iter()
            .any(|slot| slot.unwrap(self.header(), secret).is_some())
    }

    pub(crate) fn has(&self, slot: SlotId, kind: Kind) -> bool {
        self.envelope.ways().any(|way| way == (kind, slot))
    }
}

/// A new root with its two ways in, not written yet.
pub struct NewRoot<'k> {
    pub(crate) vault: Vault,
    pub(crate) entry: &'k EntryKey,
    pub(crate) recovery: &'k RecoveryKey,
}

impl<'k> NewRoot<'k> {
    /// The first root of a new installation.
    pub(crate) fn first(
        platform: Platform,
        entry: &'k EntryKey,
        recovery: &'k RecoveryKey,
        random: &mut dyn Random,
    ) -> Result<Self, VaultError> {
        let header = Header {
            installation: random::array(random)?,
            root: random::array(random)?,
            generation: 1,
        };
        Self::make(platform, header, 1, &Policy::FIRST, entry, recovery, random)
    }

    /// The root after `vault`'s: a new key and new ways in for the same
    /// installation. The count of envelopes and the policy go on.
    pub(crate) fn after(
        vault: &Vault,
        entry: &'k EntryKey,
        recovery: &'k RecoveryKey,
        random: &mut dyn Random,
    ) -> Result<Self, VaultError> {
        if vault.opens_with(&entry.0) || vault.opens_with(&recovery.0) {
            return Err(VaultError::KeyInUse);
        }
        let header = Header {
            installation: vault.header().installation,
            root: random::array(random)?,
            generation: raised(vault.header().generation)?,
        };
        let seq = raised(vault.seq())?;
        Self::make(
            vault.platform,
            header,
            seq,
            vault.policy(),
            entry,
            recovery,
            random,
        )
    }

    fn make(
        platform: Platform,
        header: Header,
        seq: u64,
        policy: &Policy,
        entry: &'k EntryKey,
        recovery: &'k RecoveryKey,
        random: &mut dyn Random,
    ) -> Result<Self, VaultError> {
        if entry.0.same(&recovery.0) {
            return Err(VaultError::KeyInUse);
        }
        let root = Secret::random(random)?;
        let mut slots = Vec::with_capacity(2);
        for (kind, way) in [(Kind::Entry, &entry.0), (Kind::Recovery, &recovery.0)] {
            let head = SlotHead::fresh(kind, random)?;
            slots.push(Slot::wrap(&header, head, Vec::new(), way, &root, random)?);
        }
        let envelope = Envelope::make(platform, header, &slots, seq, policy, &root)?;
        Ok(Self {
            vault: Vault {
                platform,
                envelope,
                root,
                latch_due: true,
                unwritten: None,
            },
            entry,
            recovery,
        })
    }

    /// The root this will be.
    pub fn header(&self) -> &Header {
        self.vault.header()
    }
}
