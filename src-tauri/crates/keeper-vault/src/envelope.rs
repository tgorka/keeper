//! The envelope (paragraphs 7 to 17 and 36 to 42): the root key `K`, wrapped
//! once for every way in, and the policy, all under one MAC.
//!
//! [`Envelope::parse`] checks the structure alone. What it holds may be shown
//! to nobody as the truth before [`crate::Protection::unlock`] has checked the
//! MAC.

use data_encoding::HEXLOWER;
use p256::elliptic_curve::sec1::FromEncodedPoint;
use p256::{AffinePoint, EncodedPoint};

use crate::bytes::{joined, put_prefixed, Take};
use crate::crypto;
use crate::error::{Bounds, FormatError};
use crate::grant::Granted;
use crate::policy::Policy;
use crate::random::{self, Random};
use crate::secret::{HardwareKey, PersonKey, Secret};

const MAGIC: &[u8; 4] = b"KENV";
const FORMAT: u8 = 1;
const SUITE: u8 = 1;
/// The longest envelope that is read at all.
pub(crate) const MOST: usize = 65_536;
const MANIFEST_LEN: usize = 8 + 4 + Policy::LEN;
const ANDROID: u8 = 1;
const APPLE: u8 = 2;

/// Where an envelope is used. It decides which hardware may be a way in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    /// No hardware.
    Linux,
    /// No hardware yet.
    MacOs,
    Android,
    Ios,
}

/// What a way in is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Entry,
    Hardware,
    Recovery,
}

impl Kind {
    fn byte(self) -> u8 {
        match self {
            Self::Entry => 1,
            Self::Hardware => 2,
            Self::Recovery => 3,
        }
    }

    fn read(byte: u8) -> Result<Self, FormatError> {
        match byte {
            1 => Ok(Self::Entry),
            2 => Ok(Self::Hardware),
            3 => Ok(Self::Recovery),
            _ => Err(FormatError::Unknown),
        }
    }
}

/// `I`: which installation something belongs to. Not a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InstallationId(pub [u8; 16]);

/// `J`: which root something belongs to. Not a secret, and what the journal of
/// a change names it by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RootId(pub [u8; 16]);

/// `B`: which installation and which root. It stays while the root stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub(crate) installation: [u8; 16],
    pub(crate) root: [u8; 16],
    pub(crate) generation: u64,
}

impl Header {
    pub const LEN: usize = 46;

    pub fn installation(&self) -> InstallationId {
        InstallationId(self.installation)
    }

    /// Which root this is. An envelope that nobody has opened yet names it too:
    /// after a crash between a new root's envelope and its latch, that is how
    /// keeper sees that the change its journal speaks of only wants finishing.
    pub fn root(&self) -> RootId {
        RootId(self.root)
    }

    /// Counts the roots of this installation from 1.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// `B` as it is written, also for a program that is told of this root.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&[FORMAT, SUITE]);
        out.extend_from_slice(&self.installation);
        out.extend_from_slice(&self.root);
        out.extend_from_slice(&self.generation.to_be_bytes());
        out
    }

    /// `I | J`, the salt of everything below `K`.
    pub(crate) fn salt(&self) -> [u8; 32] {
        let mut salt = [0; 32];
        salt[..16].copy_from_slice(&self.installation);
        salt[16..].copy_from_slice(&self.root);
        salt
    }

    /// What [`Self::bytes`] wrote.
    pub fn read(bytes: &[u8]) -> Result<Self, FormatError> {
        let mut take = Take::new(bytes);
        let header = Self::take(&mut take)?;
        take.end()?;
        Ok(header)
    }

    pub(crate) fn take(take: &mut Take) -> Result<Self, FormatError> {
        take.magic(MAGIC)?;
        take.version(FORMAT)?;
        take.version(SUITE)?;
        Ok(Self {
            installation: take.array()?,
            root: take.array()?,
            generation: take.counter()?,
        })
    }
}

/// Which slot a way in is. Not a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlotId(pub(crate) [u8; 16]);

impl SlotId {
    pub fn bytes(&self) -> [u8; 16] {
        self.0
    }
}

/// `U`: what a slot is, before anything is wrapped in it.
#[derive(Clone, Copy)]
pub(crate) struct SlotHead {
    pub(crate) kind: Kind,
    pub(crate) id: SlotId,
    pub(crate) salt: [u8; 32],
}

impl SlotHead {
    pub(crate) fn fresh(kind: Kind, random: &mut dyn Random) -> Result<Self, crate::RandomFailed> {
        Ok(Self {
            kind,
            id: SlotId(random::array(random)?),
            salt: random::array(random)?,
        })
    }

    pub(crate) fn bytes(&self) -> Vec<u8> {
        let mut out = vec![self.kind.byte()];
        out.extend_from_slice(&self.id.0);
        out.extend_from_slice(&self.salt);
        out
    }

    /// `F(B, U)`.
    fn associated(&self, header: &Header) -> Result<Vec<u8>, Bounds> {
        joined(&[&header.bytes(), &self.bytes()])
    }

    fn alias(&self, header: &Header) -> String {
        format!(
            "keeper.rest.v1.{}.{}.{}",
            HEXLOWER.encode(&header.installation),
            HEXLOWER.encode(&header.root),
            HEXLOWER.encode(&self.id.0)
        )
    }

    /// `H = D(salt, Z, "apple", B, U, descriptor)`.
    fn apple_key(
        &self,
        header: &Header,
        descriptor: &[u8],
        shared: &Secret,
    ) -> Result<HardwareKey, Bounds> {
        let rest = [header.bytes(), self.bytes()];
        crypto::derive(
            &self.salt,
            shared,
            "apple",
            &[&rest[0], &rest[1], descriptor],
        )
        .map(HardwareKey)
    }
}

#[derive(Clone)]
pub(crate) struct Slot {
    pub(crate) head: SlotHead,
    pub(crate) descriptor: Vec<u8>,
    pub(crate) nonce: [u8; 24],
    wrapped: [u8; 32],
    tag: [u8; 16],
}

impl Slot {
    /// `A`: everything of the slot but the wrapped key.
    fn clear(&self) -> Result<Vec<u8>, Bounds> {
        let mut out = self.head.bytes();
        put_prefixed(&mut out, &self.descriptor)?;
        out.extend_from_slice(&self.nonce);
        Ok(out)
    }

    pub(crate) fn wrapping_key(&self, header: &Header, way: &Secret) -> Result<Secret, Bounds> {
        crypto::derive(
            &self.head.salt,
            way,
            "wrap",
            &[&header.bytes(), &self.clear()?],
        )
    }

    /// Wraps `root` for `way`, with a fresh nonce.
    pub(crate) fn wrap(
        header: &Header,
        head: SlotHead,
        descriptor: Vec<u8>,
        way: &Secret,
        root: &Secret,
        random: &mut dyn Random,
    ) -> Result<Self, crate::VaultError> {
        let mut slot = Self {
            head,
            descriptor,
            nonce: random::array(random)?,
            wrapped: [0; 32],
            tag: [0; 16],
        };
        let key = slot.wrapping_key(header, way)?;
        let associated = joined(&[&header.bytes(), &slot.clear()?])?;
        // Encrypted where it lies on the heap: no plain copy in the slot.
        let mut buffer = Secret::copied(root.expose());
        slot.tag = crypto::seal(&key, &slot.nonce, &associated, buffer.expose_mut())?;
        slot.wrapped = *buffer.expose();
        Ok(slot)
    }

    /// The root key, if `way` belongs to this slot.
    pub(crate) fn unwrap(&self, header: &Header, way: &Secret) -> Option<Secret> {
        let key = self.wrapping_key(header, way).ok()?;
        let associated = joined(&[&header.bytes(), &self.clear().ok()?]).ok()?;
        let mut root = Secret::copied(&self.wrapped);
        crypto::open(&key, &self.nonce, &associated, root.expose_mut(), &self.tag).then_some(root)
    }

    pub(crate) fn bytes(&self) -> Result<Vec<u8>, Bounds> {
        let mut out = self.clear()?;
        out.extend_from_slice(&self.wrapped);
        out.extend_from_slice(&self.tag);
        Ok(out)
    }

    fn take(take: &mut Take, platform: Platform) -> Result<Self, FormatError> {
        let head = SlotHead {
            kind: Kind::read(take.u8()?)?,
            id: SlotId(take.array()?),
            salt: take.array()?,
        };
        let descriptor = take.prefixed()?;
        check_descriptor(head.kind, descriptor, platform)?;
        Ok(Self {
            head,
            descriptor: descriptor.to_vec(),
            nonce: take.array()?,
            wrapped: take.array()?,
            tag: take.array()?,
        })
    }
}

/// What a hardware slot says about its key.
enum Descriptor {
    Android {
        iv: [u8; 12],
        sealed: [u8; 32],
        tag: [u8; 16],
    },
    Apple {
        device_public: [u8; 65],
        peer_public: [u8; 65],
    },
}

impl Descriptor {
    fn parse(bytes: &[u8]) -> Result<Self, FormatError> {
        let mut take = Take::new(bytes);
        let descriptor = match take.u8()? {
            ANDROID => Self::Android {
                iv: take.array()?,
                sealed: take.array()?,
                tag: take.array()?,
            },
            APPLE => Self::Apple {
                device_public: take.array()?,
                peer_public: take.array()?,
            },
            _ => return Err(FormatError::Unknown),
        };
        take.end()?;
        if let Self::Apple {
            device_public,
            peer_public,
        } = &descriptor
        {
            if !(on_curve(device_public) && on_curve(peer_public)) {
                return Err(FormatError::Malformed);
            }
        }
        Ok(descriptor)
    }

    fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Android { iv, sealed, tag } => {
                [&[ANDROID][..], &iv[..], &sealed[..], &tag[..]].concat()
            }
            Self::Apple {
                device_public,
                peer_public,
            } => [&[APPLE][..], &device_public[..], &peer_public[..]].concat(),
        }
    }

    fn belongs_to(&self, platform: Platform) -> bool {
        matches!(
            (self, platform),
            (Self::Android { .. }, Platform::Android) | (Self::Apple { .. }, Platform::Ios)
        )
    }
}

fn check_descriptor(kind: Kind, bytes: &[u8], platform: Platform) -> Result<(), FormatError> {
    match kind {
        Kind::Entry | Kind::Recovery if bytes.is_empty() => Ok(()),
        Kind::Entry | Kind::Recovery => Err(FormatError::Malformed),
        Kind::Hardware if Descriptor::parse(bytes)?.belongs_to(platform) => Ok(()),
        Kind::Hardware => Err(FormatError::OtherPlatform),
    }
}

/// Whether these are the uncompressed coordinates of a point of P-256.
fn on_curve(point: &[u8; 65]) -> bool {
    point[0] == 4
        && EncodedPoint::from_bytes(point)
            .is_ok_and(|point| bool::from(AffinePoint::from_encoded_point(&point).is_some()))
}

/// Exactly the password entry and the recovery key, with hardware between them
/// where there is some, in this order; one of the kinds may stand twice.
fn kinds_fit(kinds: &[Kind]) -> bool {
    let count = |kind| kinds.iter().filter(|other| **other == kind).count();
    let counts = [
        count(Kind::Entry),
        count(Kind::Hardware),
        count(Kind::Recovery),
    ];
    kinds.is_sorted()
        && (1..=2).contains(&counts[0])
        && counts[1] <= 2
        && (1..=2).contains(&counts[2])
        && counts.iter().filter(|count| **count == 2).count() <= 1
}

fn all_differ<T: PartialEq>(values: &[T]) -> bool {
    values
        .iter()
        .enumerate()
        .all(|(at, value)| !values[..at].contains(value))
}

/// An envelope whose structure is right. Nothing in it is proven yet.
#[derive(Clone)]
pub struct Envelope {
    pub(crate) header: Header,
    pub(crate) slots: Vec<Slot>,
    pub(crate) seq: u64,
    pub(crate) policy: Policy,
    bytes: Vec<u8>,
}

impl Envelope {
    /// Checks the structure, before any hardware or person is asked.
    pub fn parse(bytes: &[u8], platform: Platform) -> Result<Self, FormatError> {
        let mut take = Take::new(bytes);
        // The version first: what a newer keeper wrote may be longer, and is
        // still not damaged.
        let header = Header::take(&mut take)?;
        if bytes.len() > MOST {
            return Err(FormatError::Malformed);
        }
        let count = take.u8()?;
        let slots = (0..count)
            .map(|_| Slot::take(&mut take, platform))
            .collect::<Result<Vec<_>, _>>()?;
        let manifest = take.prefixed()?;
        let _mac: [u8; 32] = take.array()?;
        take.end()?;

        let kinds: Vec<_> = slots.iter().map(|slot| slot.head.kind).collect();
        let ids: Vec<_> = slots.iter().map(|slot| slot.head.id).collect();
        let salts: Vec<_> = slots.iter().map(|slot| slot.head.salt).collect();
        let nonces: Vec<_> = slots.iter().map(|slot| slot.nonce).collect();
        if !(kinds_fit(&kinds) && all_differ(&ids) && all_differ(&salts) && all_differ(&nonces)) {
            return Err(FormatError::Malformed);
        }

        let mut take = Take::new(manifest);
        let seq = take.counter()?;
        let policy = Policy::parse(take.prefixed()?)?;
        take.end()?;
        Ok(Self {
            header,
            slots,
            seq,
            policy,
            bytes: bytes.to_vec(),
        })
    }

    /// Writes an envelope and its MAC, and reads it again, so that nothing
    /// leaves here that would not be read.
    pub(crate) fn make(
        platform: Platform,
        header: Header,
        slots: &[Slot],
        seq: u64,
        policy: &Policy,
        root: &Secret,
    ) -> Result<Self, crate::VaultError> {
        let mut bytes = header.bytes();
        bytes.push(u8::try_from(slots.len()).map_err(|_| Bounds)?);
        for slot in slots {
            bytes.extend_from_slice(&slot.bytes()?);
        }
        let mut manifest = Vec::with_capacity(MANIFEST_LEN);
        manifest.extend_from_slice(&seq.to_be_bytes());
        put_prefixed(&mut manifest, &policy.bytes())?;
        put_prefixed(&mut bytes, &manifest)?;
        let mac = crypto::mac(&manifest_key(root, &header)?, &bytes)?;
        bytes.extend_from_slice(&mac);
        Ok(Self::parse(&bytes, platform)?)
    }

    /// The bytes as they stand on the disk. They are not secret: with the
    /// folder's own configuration they are the recovery bundle.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    /// The ways in, as they stand: of two of one kind the older is first.
    pub fn ways(&self) -> impl Iterator<Item = (Kind, SlotId)> + '_ {
        self.slots.iter().map(|slot| (slot.head.kind, slot.head.id))
    }

    /// The names of the hardware keys that belong here. Any other key of
    /// keeper's in the hardware is a left-over.
    pub fn aliases(&self) -> Vec<String> {
        self.of_kind(Kind::Hardware)
            .map(|slot| slot.head.alias(&self.header))
            .collect()
    }

    /// The hardware slot a grant was given for. Without a grant the hardware
    /// is not asked at all (paragraph 22), and each time it is asked the grant
    /// is looked at anew.
    pub fn hardware(&self, granted: Granted) -> Option<HardwareSlot<'_>> {
        self.of_kind(Kind::Hardware)
            .find(|slot| slot.head.id == granted.slot)
            .map(|slot| HardwareSlot {
                header: &self.header,
                slot,
            })
    }

    /// Opens one slot. Of two of one kind the newer is tried first; that one
    /// of them does not open is no error if the other does (paragraph 39).
    pub(crate) fn unwrap(&self, kind: Kind, way: &Secret) -> Option<(SlotId, Secret)> {
        self.of_kind(kind).rev().find_map(|slot| {
            slot.unwrap(&self.header, way)
                .map(|root| (slot.head.id, root))
        })
    }

    pub(crate) fn open(&self, key: &PersonKey) -> Option<(SlotId, Secret)> {
        self.unwrap(key.kind(), key.secret())
    }

    /// Whether every byte is as the holder of `root` wrote it.
    pub(crate) fn mac_fits(&self, root: &Secret) -> bool {
        let Some((body, mac)) = self.bytes.split_last_chunk::<32>() else {
            return false;
        };
        manifest_key(root, &self.header).is_ok_and(|key| crypto::mac_fits(&key, body, mac))
    }

    pub(crate) fn of_kind(&self, kind: Kind) -> impl DoubleEndedIterator<Item = &Slot> {
        self.slots.iter().filter(move |slot| slot.head.kind == kind)
    }
}

pub(crate) fn manifest_key(root: &Secret, header: &Header) -> Result<Secret, Bounds> {
    crate::keys::below(root, header, "manifest", &[])
}

/// A hardware slot that may be opened now. The platform does the opening; this
/// says what to ask it for.
pub struct HardwareSlot<'e> {
    header: &'e Header,
    slot: &'e Slot,
}

/// What the platform's hardware is to do, and with what.
pub enum HardwareRequest {
    /// AES-256-GCM decryption under the key `alias`. The answer is the plain
    /// text.
    Android {
        iv: [u8; 12],
        sealed: [u8; 32],
        tag: [u8; 16],
        associated: Vec<u8>,
    },
    /// Diffie-Hellman of the hardware's key with `peer_public`. The answer is
    /// the x-coordinate, 32 bytes with zeros in front.
    Apple {
        device_public: [u8; 65],
        peer_public: [u8; 65],
    },
}

impl HardwareSlot<'_> {
    pub fn id(&self) -> SlotId {
        self.slot.head.id
    }

    /// The name of the key in the hardware.
    pub fn alias(&self) -> String {
        self.slot.head.alias(self.header)
    }

    pub fn request(&self) -> Result<HardwareRequest, crate::VaultError> {
        Ok(match Descriptor::parse(&self.slot.descriptor)? {
            Descriptor::Android { iv, sealed, tag } => HardwareRequest::Android {
                iv,
                sealed,
                tag,
                associated: self.slot.head.associated(self.header)?,
            },
            Descriptor::Apple {
                device_public,
                peer_public,
            } => HardwareRequest::Apple {
                device_public,
                peer_public,
            },
        })
    }

    /// The key of this way in, from what the hardware answered. One answer is
    /// one key, good for one try.
    pub fn key(self, answer: &[u8; 32]) -> Result<HardwareKey, crate::VaultError> {
        let answer = Secret::copied(answer);
        Ok(match Descriptor::parse(&self.slot.descriptor)? {
            Descriptor::Android { .. } => HardwareKey(answer),
            Descriptor::Apple { .. } => {
                self.slot
                    .head
                    .apple_key(self.header, &self.slot.descriptor, &answer)?
            }
        })
    }
}

/// A hardware slot that is being made: the platform makes its key under
/// [`Self::alias`] and then answers through [`Self::android`] or
/// [`Self::apple`].
pub struct HardwareDraft {
    pub(crate) header: Header,
    pub(crate) head: SlotHead,
    pub(crate) secret: Secret,
}

impl HardwareDraft {
    /// The name the key gets in the hardware.
    pub fn alias(&self) -> String {
        self.head.alias(&self.header)
    }

    /// What Android's AES-256-GCM binds beside the sealed bytes.
    pub fn associated(&self) -> Result<Vec<u8>, Bounds> {
        self.head.associated(&self.header)
    }

    /// The 32 bytes that Android's hardware seals.
    pub fn secret(&self) -> &[u8; 32] {
        self.secret.expose()
    }

    pub fn android(self, iv: [u8; 12], sealed: [u8; 32], tag: [u8; 16]) -> NewHardware {
        NewHardware {
            header: self.header,
            head: self.head,
            descriptor: Descriptor::Android { iv, sealed, tag }.bytes(),
            key: HardwareKey(self.secret),
        }
    }

    pub fn apple(
        self,
        device_public: [u8; 65],
        peer_public: [u8; 65],
        shared: &[u8; 32],
    ) -> Result<NewHardware, crate::VaultError> {
        let descriptor = Descriptor::Apple {
            device_public,
            peer_public,
        }
        .bytes();
        Descriptor::parse(&descriptor)?;
        let key = self
            .head
            .apple_key(&self.header, &descriptor, &Secret::copied(shared))?;
        Ok(NewHardware {
            header: self.header,
            head: self.head,
            descriptor,
            key,
        })
    }
}

/// A hardware way in, ready for [`crate::Protection::add_hardware`].
///
/// Adding takes it, also when it is refused or cannot be written. Then the
/// person begins anew: another draft, another key in the hardware, another
/// finger. The key under the alias of the first draft is a left-over that
/// belongs to no envelope and may be deleted: see [`Envelope::aliases`].
pub struct NewHardware {
    pub(crate) header: Header,
    pub(crate) head: SlotHead,
    pub(crate) descriptor: Vec<u8>,
    pub(crate) key: HardwareKey,
}
