//! What an open vault gives to another program of keeper's own (AD-12): the
//! root to the one that keeps it, and single keys below it to the one that
//! works with the stores.
//!
//! These types show their bytes, for they have to go over a line. Whoever
//! writes them to one wipes what it wrote from; what comes in is wiped where it
//! came from. As all secrets here, they are neither copied nor printed.

use zeroize::Zeroize;

use crate::envelope::Header;
use crate::error::Bounds;
use crate::keys::{DatabaseKey, JournalKey, SqlcipherSalt};
use crate::sealed::{Name, Purpose, SealingKey};
use crate::secret::Secret;
use crate::vault::Vault;

/// The root key on its way to the program that keeps it. An open vault makes
/// it and is used up by it, so that the key stays with one of the two.
///
/// One that came in over a line proves nothing until
/// [`crate::Protection::take_over`] has opened the envelope with it.
pub struct RootInHand(pub(crate) Secret);

impl Vault {
    /// Gives the root to the program that keeps it, and ends this vault.
    pub fn hand_over(self) -> RootInHand {
        RootInHand(self.root)
    }

    /// Whether this is the root that `root` is, in constant time: whoever has it
    /// opened the envelope too.
    pub fn holds(&self, root: &RootInHand) -> bool {
        self.root.same(&root.0)
    }

    /// One key below the root, for the program that works with the stores. Not
    /// the pair's, by any name: who keeps the root keeps that.
    pub fn single(&self, name: &KeyName) -> Result<SingleKey, NoSuchKey> {
        let key = match name {
            KeyName::Database => self.below("db", &[]),
            KeyName::Sealing(Purpose::Pair) => return Err(NoSuchKey),
            KeyName::Sealing(purpose) => self.below("seal", &[purpose.word().as_bytes()]),
            KeyName::Journal => self.below("journal", &[]),
            KeyName::SqlcipherSalt(store) => {
                self.below("sqlcipher-salt", &[Name::new(store)?.bytes()])
            }
        }?;
        Ok(SingleKey {
            name: name.clone(),
            header: *self.header(),
            key,
        })
    }
}

impl RootInHand {
    pub fn expose(&self) -> &[u8; 32] {
        self.0.expose()
    }

    /// Takes it from a buffer and wipes the buffer.
    pub fn take(from: &mut [u8; 32]) -> Self {
        Self(taken(from))
    }
}

fn taken(from: &mut [u8; 32]) -> Secret {
    let secret = Secret::copied(from);
    from.zeroize();
    secret
}

/// The keys that another program may ask for by name.
///
/// A closed folder's password has no name here, and [`Vault::single`] refuses the
/// purpose of the pair: who keeps the root runs the folder, and nobody else has
/// a use for them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum KeyName {
    /// [`DatabaseKey`]
    Database,
    /// [`SealingKey`]
    Sealing(Purpose),
    /// [`JournalKey`]
    Journal,
    /// [`SqlcipherSalt`] of the store with this name.
    SqlcipherSalt(String),
}

/// No key is handed over by this name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("there is no key to be handed over by this name")]
pub struct NoSuchKey;

impl From<Bounds> for NoSuchKey {
    fn from(_: Bounds) -> Self {
        Self
    }
}

/// One key below the root, with its name and the root it belongs to.
pub struct SingleKey {
    name: KeyName,
    header: Header,
    key: Secret,
}

impl SingleKey {
    pub fn name(&self) -> &KeyName {
        &self.name
    }

    /// The root it was derived from.
    pub fn header(&self) -> &Header {
        &self.header
    }

    pub fn expose(&self) -> &[u8; 32] {
        self.key.expose()
    }

    /// Takes it from a buffer and wipes the buffer.
    pub fn take(name: KeyName, header: Header, from: &mut [u8; 32]) -> Self {
        Self {
            name,
            header,
            key: taken(from),
        }
    }

    pub fn database(self) -> Option<DatabaseKey> {
        (self.name == KeyName::Database).then_some(DatabaseKey(self.key))
    }

    pub fn journal(self) -> Option<JournalKey> {
        (self.name == KeyName::Journal).then_some(JournalKey(self.key))
    }

    pub fn sealing(self) -> Option<SealingKey> {
        let KeyName::Sealing(purpose) = self.name else {
            return None;
        };
        Some(SealingKey {
            key: self.key,
            header: self.header,
            purpose,
        })
    }

    pub fn sqlcipher_salt(self) -> Option<SqlcipherSalt> {
        let KeyName::SqlcipherSalt(_) = self.name else {
            return None;
        };
        let (salt, _) = self.key.expose().split_first_chunk()?;
        Some(SqlcipherSalt(*salt))
    }
}
