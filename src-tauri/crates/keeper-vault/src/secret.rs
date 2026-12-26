//! Secrets as types. None of them can be copied, printed or compared but in
//! constant time, and each is wiped when it goes.

use subtle::ConstantTimeEq;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::envelope::Kind;
use crate::error::RandomFailed;
use crate::random::{Random, SystemRandom};

/// 32 secret bytes. They lie on the heap, so that moving the value moves an
/// address and leaves no second copy behind.
pub(crate) struct Secret(Box<[u8; 32]>);

impl Secret {
    /// 32 zero bytes, to be filled in place.
    pub(crate) fn blank() -> Self {
        Self(Box::new([0; 32]))
    }

    pub(crate) fn random(random: &mut dyn Random) -> Result<Self, RandomFailed> {
        let mut secret = Self::blank();
        random.fill(secret.expose_mut())?;
        Ok(secret)
    }

    pub(crate) fn copied(bytes: &[u8; 32]) -> Self {
        let mut secret = Self::blank();
        secret.0.copy_from_slice(bytes);
        secret
    }

    pub(crate) fn expose(&self) -> &[u8; 32] {
        &self.0
    }

    pub(crate) fn expose_mut(&mut self) -> &mut [u8; 32] {
        &mut self.0
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        self.0.as_slice().ct_eq(other.0.as_slice()).into()
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl ZeroizeOnDrop for Secret {}

/// `P`: the key kept as a password entry.
pub struct EntryKey(pub(crate) Secret);

/// `R`: the recovery key kept on paper. It may do all that [`EntryKey`] may.
pub struct RecoveryKey(pub(crate) Secret);

/// `H`: the key a device's hardware gives after a finger, a face or a PIN. It
/// comes from [`crate::HardwareSlot::key`] alone and is good for one try.
pub struct HardwareKey(pub(crate) Secret);

macro_rules! made_by_keeper {
    ($name:ident) => {
        impl $name {
            /// A fresh key from the system's random source.
            pub fn generate() -> Result<Self, RandomFailed> {
                Self::generate_with(&mut SystemRandom)
            }

            /// A fresh key from the given source.
            pub fn generate_with(random: &mut dyn Random) -> Result<Self, RandomFailed> {
                Secret::random(random).map(Self)
            }

            /// Whether this is the same key, in constant time: how keeper sees
            /// that a key it showed has come back whole.
            pub fn same_as(&self, other: &Self) -> bool {
                self.0.same(&other.0)
            }
        }
    };
}

made_by_keeper!(EntryKey);
made_by_keeper!(RecoveryKey);

/// A key that a person keeps: the password entry or the recovery key. Either
/// opens, recovers, and allows a change. The hardware's key is none of them.
pub enum PersonKey<'a> {
    Entry(&'a EntryKey),
    Recovery(&'a RecoveryKey),
}

impl PersonKey<'_> {
    pub(crate) fn kind(&self) -> Kind {
        match self {
            Self::Entry(_) => Kind::Entry,
            Self::Recovery(_) => Kind::Recovery,
        }
    }

    pub(crate) fn secret(&self) -> &Secret {
        match self {
            Self::Entry(key) => &key.0,
            Self::Recovery(key) => &key.0,
        }
    }
}
