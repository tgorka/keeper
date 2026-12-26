//! The grant of a phone (paragraphs 22, 47 and 51): for how long after a
//! person's unlock the hardware may be asked at all. It is checked before the
//! hardware is, so its MAC comes from a hardware key that needs nobody.

use subtle::ConstantTimeEq;

use crate::bytes::Take;
use crate::crypto;
use crate::envelope::{Kind, SlotId};
use crate::error::FormatError;
use crate::policy::{BootNs, Policy};
use crate::secret::Secret;
use crate::vault::{Presence, Vault};

const BODY_LEN: usize = 48;
/// The length of a grant on the disk.
pub const GRANT_LEN: usize = BODY_LEN + 32;

/// There is no grant that holds, whatever the reason: ask for the key of the
/// password entry or the recovery key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the key of the password entry or the recovery key is needed")]
pub struct NoGrant;

/// HMAC-SHA256 under the hardware's key for grants, a key for this alone.
pub trait GrantMac {
    fn mac(&self, body: &[u8]) -> Result<[u8; 32], NoGrant>;
}

/// The same with a key that is given in, for a platform that hands it over.
pub struct GrantKey(Secret);

impl GrantKey {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(Secret::copied(key))
    }
}

impl GrantMac for GrantKey {
    fn mac(&self, body: &[u8]) -> Result<[u8; 32], NoGrant> {
        crypto::mac(&self.0, body).map_err(|_| NoGrant)
    }
}

/// A moment on the clock that counts sleep, in the boot it belongs to. Where
/// the system names no boot there is no moment, and so no grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub boot: BootId,
    pub now: BootNs,
}

/// Which boot of the machine it is, as the system names it. Not a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BootId(pub [u8; 16]);

/// A grant, made at a person's unlock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grant {
    pub(crate) boot: [u8; 16],
    pub(crate) slot: SlotId,
    pub(crate) issued_ns: u64,
    pub(crate) deadline_ns: u64,
}

/// The proof that a grant holds now, for one hardware slot and for asking it
/// once.
pub struct Granted {
    pub(crate) slot: SlotId,
}

impl Grant {
    /// The grant for the newest hardware slot, from the unlock at `moment`
    /// until the long limit. One unlock gives one grant.
    pub fn issue(presence: Presence, vault: &Vault, moment: Moment) -> Result<Self, NoGrant> {
        if presence.root != vault.envelope.header.root {
            return Err(NoGrant);
        }
        let slot = vault
            .envelope
            .of_kind(Kind::Hardware)
            .next_back()
            .ok_or(NoGrant)?;
        Ok(Self {
            boot: moment.boot.0,
            slot: slot.head.id,
            issued_ns: moment.now.0,
            deadline_ns: vault.policy().deadline(moment.now).ok_or(NoGrant)?.0,
        })
    }

    /// The same grant under the policy that holds now, counted from the same
    /// unlock. It never ends later than before.
    pub fn tightened(self, policy: &Policy) -> Self {
        let deadline = policy.deadline(BootNs(self.issued_ns));
        Self {
            deadline_ns: deadline.map_or(self.deadline_ns, |at| at.0.min(self.deadline_ns)),
            ..self
        }
    }

    pub fn seal(&self, key: &dyn GrantMac) -> Result<[u8; GRANT_LEN], NoGrant> {
        let body = self.body();
        let mut out = [0; GRANT_LEN];
        out[..BODY_LEN].copy_from_slice(&body);
        out[BODY_LEN..].copy_from_slice(&key.mac(&body)?);
        Ok(out)
    }

    /// Reads a grant that `key` made. It may have ended: see [`Self::holds`].
    pub fn read(bytes: &[u8], key: &dyn GrantMac) -> Result<Self, NoGrant> {
        let (body, mac) = bytes
            .split_first_chunk::<BODY_LEN>()
            .filter(|(_, mac)| mac.len() == 32)
            .ok_or(NoGrant)?;
        if !bool::from(key.mac(body)?.as_slice().ct_eq(mac)) {
            return Err(NoGrant);
        }
        Self::parse(body).map_err(|_| NoGrant)
    }

    /// Whether the hardware may be asked now: this boot, a clock that did not
    /// go back, and before the deadline.
    pub fn holds(&self, moment: Moment) -> Result<Granted, NoGrant> {
        let now_ns = moment.now.0;
        let holds =
            self.boot == moment.boot.0 && self.issued_ns <= now_ns && now_ns < self.deadline_ns;
        holds.then_some(Granted { slot: self.slot }).ok_or(NoGrant)
    }

    fn body(&self) -> [u8; BODY_LEN] {
        let mut out = [0; BODY_LEN];
        out[..16].copy_from_slice(&self.boot);
        out[16..32].copy_from_slice(&self.slot.0);
        out[32..40].copy_from_slice(&self.issued_ns.to_be_bytes());
        out[40..].copy_from_slice(&self.deadline_ns.to_be_bytes());
        out
    }

    fn parse(body: &[u8]) -> Result<Self, FormatError> {
        let mut take = Take::new(body);
        let grant = Self {
            boot: take.array()?,
            slot: SlotId(take.array()?),
            issued_ns: take.u64()?,
            deadline_ns: take.u64()?,
        };
        take.end()?;
        Ok(grant)
    }
}
