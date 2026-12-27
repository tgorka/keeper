//! Binary framing for passing derived store keys from `keeperd` to a freshly
//! spawned `keeper` window (`Mode::Shell`) over a one-shot close-on-exec pipe
//! (`E02-REQ-25`, `E02-REQ-26`, `AD-12`).
//!
//! Neither `K`, `P`, nor `R` ever enters this bundle: it carries only the
//! `Database` key, the five `Sealing` keys for `keeper-sealed`, their shared
//! vault [`Header`], and the `starts_locked` bit telling the window whether to
//! open behind the lock screen (`E02-REQ-26`).
//!
//! Framing is strictly fixed-length: [`WindowKeysBundle::decode`] rejects empty
//! input, truncated frames, trailing bytes, invalid flags, duplicate or
//! unexpected [`Purpose`] tags, and mismatched headers, and wipes its input
//! buffer on every return path.

use std::fmt;
use std::io::Read;

use keeper_vault::{DatabaseKey, Header, KeyName, Purpose, SealingKey, SingleKey};
use zeroize::{Zeroize as _, Zeroizing};

/// The five sealing purposes carried by [`WindowKeysBundle`] and consumed by
/// `keeper-sealed`.
pub const SEALED_PURPOSES: [Purpose; 5] = [
    Purpose::Queue,
    Purpose::Plan,
    Purpose::Draft,
    Purpose::Settings,
    Purpose::State,
];

const MAGIC: &[u8; 4] = b"KWKB";
const VERSION: u8 = 1;
const KEY_LEN: usize = 32;
/// `MAGIC(4) + VERSION(1) + STARTS_LOCKED(1) + HEADER(46) + DB_KEY(32) + 5 * (TAG(1) + KEY(32))`
pub const FRAME_LEN: usize =
    4 + 1 + 1 + Header::LEN + KEY_LEN + SEALED_PURPOSES.len() * (1 + KEY_LEN);

/// Why a [`WindowKeysBundle`] could not be built or decoded. Carries zero key
/// material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WindowKeysError {
    #[error("the window key bundle is empty, truncated, or has trailing bytes")]
    FrameLength,
    #[error("the window key bundle header is malformed or of another version")]
    Malformed,
    #[error("the window key bundle keys do not match the required set and shared root header")]
    InvalidKeys,
    #[error("the window key pipe could not be read")]
    Io,
}

/// Derived store keys handed from `keeperd` to `keeper` (`Mode::Shell`) at
/// spawn time. Never holds `K`, `P`, or `R`.
pub struct WindowKeysBundle {
    starts_locked: bool,
    header: Header,
    db: SingleKey,
    sealing: [SingleKey; 5],
}

impl fmt::Debug for WindowKeysBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WindowKeysBundle")
            .field("starts_locked", &self.starts_locked)
            .field("generation", &self.header.generation())
            .field("keys", &"[redacted]")
            .finish()
    }
}

/// Drop guard that wipes the caller's decode buffer on every exit path.
struct WipeOnDrop<'a>(&'a mut [u8]);

impl Drop for WipeOnDrop<'_> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

fn purpose_tag(purpose: Purpose) -> Option<u8> {
    match purpose {
        Purpose::Queue => Some(1),
        Purpose::Plan => Some(2),
        Purpose::Draft => Some(3),
        Purpose::Settings => Some(4),
        Purpose::State => Some(5),
        Purpose::Pair | Purpose::CutDrives => None,
    }
}

fn purpose_from_tag(tag: u8) -> Option<Purpose> {
    match tag {
        1 => Some(Purpose::Queue),
        2 => Some(Purpose::Plan),
        3 => Some(Purpose::Draft),
        4 => Some(Purpose::Settings),
        5 => Some(Purpose::State),
        _ => None,
    }
}

impl WindowKeysBundle {
    /// Build a validated bundle from `keeper-key`-issued derived keys.
    ///
    /// Verifies that `db` is [`KeyName::Database`], that `sealing` contains all
    /// five distinct [`SEALED_PURPOSES`] variants, and that all six keys share
    /// one identical [`Header`]. Keys are canonicalized into [`SEALED_PURPOSES`]
    /// order.
    pub fn new(
        starts_locked: bool,
        db: SingleKey,
        sealing: [SingleKey; 5],
    ) -> Result<Self, WindowKeysError> {
        if *db.name() != KeyName::Database {
            return Err(WindowKeysError::InvalidKeys);
        }
        let header = *db.header();
        let mut slots: [Option<SingleKey>; 5] = [None, None, None, None, None];
        for key in sealing {
            if *key.header() != header {
                return Err(WindowKeysError::InvalidKeys);
            }
            let KeyName::Sealing(purpose) = *key.name() else {
                return Err(WindowKeysError::InvalidKeys);
            };
            let Some(index) = SEALED_PURPOSES.iter().position(|p| *p == purpose) else {
                return Err(WindowKeysError::InvalidKeys);
            };
            if slots[index].is_some() {
                return Err(WindowKeysError::InvalidKeys);
            }
            slots[index] = Some(key);
        }
        let [q, p, d, s, st] = slots;
        let ordered = match (q, p, d, s, st) {
            (Some(q), Some(p), Some(d), Some(s), Some(st)) => [q, p, d, s, st],
            _ => return Err(WindowKeysError::InvalidKeys),
        };
        Ok(Self {
            starts_locked,
            header,
            db,
            sealing: ordered,
        })
    }

    /// Whether the spawned window must open behind the lock screen (`E02-REQ-26`).
    #[must_use]
    pub fn starts_locked(&self) -> bool {
        self.starts_locked
    }

    /// The shared vault header of every key in this bundle.
    #[must_use]
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// Consume the bundle into `(starts_locked, DatabaseKey, [SealingKey; 5])`.
    pub fn into_keys(self) -> Result<(bool, DatabaseKey, [SealingKey; 5]), WindowKeysError> {
        let starts_locked = self.starts_locked;
        let db = self.db.database().ok_or(WindowKeysError::InvalidKeys)?;
        let [q, p, d, s, st] = self.sealing;
        let sealing = [
            q.sealing().ok_or(WindowKeysError::InvalidKeys)?,
            p.sealing().ok_or(WindowKeysError::InvalidKeys)?,
            d.sealing().ok_or(WindowKeysError::InvalidKeys)?,
            s.sealing().ok_or(WindowKeysError::InvalidKeys)?,
            st.sealing().ok_or(WindowKeysError::InvalidKeys)?,
        ];
        Ok((starts_locked, db, sealing))
    }

    /// Encode into an exact-length zeroizing buffer (`FRAME_LEN` bytes).
    #[must_use]
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        let mut out = Zeroizing::new(Vec::with_capacity(FRAME_LEN));
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.push(u8::from(self.starts_locked));
        out.extend_from_slice(&self.header.bytes());
        out.extend_from_slice(self.db.expose());
        for (expected, key) in SEALED_PURPOSES.iter().zip(self.sealing.iter()) {
            let tag = purpose_tag(*expected).unwrap_or(0);
            out.push(tag);
            out.extend_from_slice(key.expose());
        }
        out
    }

    /// Decode a bundle from `buf`, requiring exact [`FRAME_LEN`] framing and
    /// wiping `buf` on every path (success or failure).
    pub fn decode(buf: &mut [u8]) -> Result<Self, WindowKeysError> {
        let wipe = WipeOnDrop(buf);
        let bytes = &mut *wipe.0;
        if bytes.len() != FRAME_LEN {
            return Err(WindowKeysError::FrameLength);
        }
        if &bytes[..4] != MAGIC || bytes[4] != VERSION {
            return Err(WindowKeysError::Malformed);
        }
        let starts_locked = match bytes[5] {
            0 => false,
            1 => true,
            _ => return Err(WindowKeysError::Malformed),
        };
        let header_end = 6 + Header::LEN;
        let header = Header::read(&bytes[6..header_end]).map_err(|_| WindowKeysError::Malformed)?;
        let db_end = header_end + KEY_LEN;
        let db_raw = <&mut [u8; KEY_LEN]>::try_from(&mut bytes[header_end..db_end])
            .map_err(|_| WindowKeysError::Malformed)?;
        let db = SingleKey::take(KeyName::Database, header, db_raw);

        let mut slots: [Option<SingleKey>; 5] = [None, None, None, None, None];
        let mut offset = db_end;
        for _ in 0..SEALED_PURPOSES.len() {
            let tag = bytes[offset];
            let purpose = purpose_from_tag(tag).ok_or(WindowKeysError::InvalidKeys)?;
            let index = SEALED_PURPOSES
                .iter()
                .position(|p| *p == purpose)
                .ok_or(WindowKeysError::InvalidKeys)?;
            if slots[index].is_some() {
                return Err(WindowKeysError::InvalidKeys);
            }
            let key_start = offset + 1;
            let key_end = key_start + KEY_LEN;
            let key_raw = <&mut [u8; KEY_LEN]>::try_from(&mut bytes[key_start..key_end])
                .map_err(|_| WindowKeysError::Malformed)?;
            slots[index] = Some(SingleKey::take(KeyName::Sealing(purpose), header, key_raw));
            offset = key_end;
        }
        if offset != FRAME_LEN {
            return Err(WindowKeysError::FrameLength);
        }
        let [q, p, d, s, st] = slots;
        let sealing = match (q, p, d, s, st) {
            (Some(q), Some(p), Some(d), Some(s), Some(st)) => [q, p, d, s, st],
            _ => return Err(WindowKeysError::InvalidKeys),
        };
        Ok(Self {
            starts_locked,
            header,
            db,
            sealing,
        })
    }

    /// Read and decode one exact frame from a pipe/reader, reading at most
    /// `FRAME_LEN + 1` bytes so a hostile or buggy writer can never cause
    /// unbounded allocation and trailing bytes are rejected.
    pub fn read_from(reader: &mut impl Read) -> Result<Self, WindowKeysError> {
        let mut buf = Zeroizing::new(Vec::with_capacity(FRAME_LEN + 1));
        let mut limited = reader.take((FRAME_LEN + 1) as u64);
        limited
            .read_to_end(&mut buf)
            .map_err(|_| WindowKeysError::Io)?;
        Self::decode(&mut buf)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use keeper_vault::{Dir, EntryKey, Folders, Platform, Protection, RecoveryKey, Vault};

    use super::*;

    fn make_vault() -> Vault {
        let [envelopes, latches] = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let mut protection = Protection::new(
            Platform::Linux,
            Folders {
                envelopes: Dir::open(envelopes.path()).unwrap(),
                latches: Dir::open(latches.path()).unwrap(),
            },
        );
        let entry = EntryKey::generate().unwrap();
        let recovery = RecoveryKey::generate().unwrap();
        protection.create(&entry, &recovery, false).unwrap().vault
    }

    fn bundle_from(vault: &Vault, starts_locked: bool) -> WindowKeysBundle {
        let db = vault.single(&KeyName::Database).unwrap();
        let sealing = SEALED_PURPOSES.map(|p| vault.single(&KeyName::Sealing(p)).unwrap());
        WindowKeysBundle::new(starts_locked, db, sealing).unwrap()
    }

    #[test]
    fn round_trip_preserves_keys_and_wipes_input_buffer() {
        let vault = make_vault();
        for starts_locked in [true, false] {
            let bundle = bundle_from(&vault, starts_locked);
            let debug_text = format!("{bundle:?}");
            assert!(debug_text.contains("[redacted]"), "{debug_text}");
            let expected_db = vault.database_key().unwrap().raw();
            assert!(!debug_text.contains(expected_db.as_str()));

            let mut encoded = bundle.encode();
            assert_eq!(encoded.len(), FRAME_LEN);
            let decoded = WindowKeysBundle::decode(&mut encoded).unwrap();
            assert!(
                encoded.iter().all(|&b| b == 0),
                "decode must zeroize input buffer on success"
            );
            assert_eq!(decoded.starts_locked(), starts_locked);
            assert_eq!(decoded.header(), vault.header());

            let (locked_flag, db, sealing) = decoded.into_keys().unwrap();
            assert_eq!(locked_flag, starts_locked);
            assert_eq!(*db.raw(), *expected_db);
            for (expected, key) in SEALED_PURPOSES.iter().zip(sealing.iter()) {
                assert_eq!(key.purpose(), *expected);
                assert_eq!(key.header(), vault.header());
            }
        }
    }

    #[test]
    fn decode_rejects_empty_truncated_trailing_and_bad_frames_and_wipes_buffer() {
        let vault = make_vault();
        let valid = bundle_from(&vault, true).encode();

        // Empty pipe.
        let mut empty = Vec::new();
        assert_eq!(
            WindowKeysBundle::decode(&mut empty).unwrap_err(),
            WindowKeysError::FrameLength
        );

        // Truncated.
        let mut truncated = valid[..FRAME_LEN - 1].to_vec();
        assert_eq!(
            WindowKeysBundle::decode(&mut truncated).unwrap_err(),
            WindowKeysError::FrameLength
        );
        assert!(truncated.iter().all(|&b| b == 0));

        // Trailing byte.
        let mut trailing = valid.to_vec();
        trailing.push(0x42);
        assert_eq!(
            WindowKeysBundle::decode(&mut trailing).unwrap_err(),
            WindowKeysError::FrameLength
        );
        assert!(trailing.iter().all(|&b| b == 0));

        // Invalid starts_locked flag.
        let mut bad_flag = valid.to_vec();
        bad_flag[5] = 2;
        assert_eq!(
            WindowKeysBundle::decode(&mut bad_flag).unwrap_err(),
            WindowKeysError::Malformed
        );
        assert!(bad_flag.iter().all(|&b| b == 0));

        // Duplicate purpose tag on the wire.
        let mut dup_tag = valid.to_vec();
        let second_tag_at = 6 + Header::LEN + KEY_LEN + (1 + KEY_LEN);
        dup_tag[second_tag_at] = 1; // Queue duplicated
        assert_eq!(
            WindowKeysBundle::decode(&mut dup_tag).unwrap_err(),
            WindowKeysError::InvalidKeys
        );
        assert!(dup_tag.iter().all(|&b| b == 0));

        // Unknown purpose tag on the wire.
        let mut unknown_tag = valid.to_vec();
        let first_tag_at = 6 + Header::LEN + KEY_LEN;
        unknown_tag[first_tag_at] = 99;
        assert_eq!(
            WindowKeysBundle::decode(&mut unknown_tag).unwrap_err(),
            WindowKeysError::InvalidKeys
        );
        assert!(unknown_tag.iter().all(|&b| b == 0));
    }

    #[test]
    fn constructor_rejects_duplicate_purpose_wrong_kind_and_mismatched_headers() {
        let vault_a = make_vault();
        let vault_b = make_vault();

        // Duplicate purpose.
        let db = vault_a.single(&KeyName::Database).unwrap();
        let dup = [
            vault_a.single(&KeyName::Sealing(Purpose::Queue)).unwrap(),
            vault_a.single(&KeyName::Sealing(Purpose::Queue)).unwrap(),
            vault_a.single(&KeyName::Sealing(Purpose::Draft)).unwrap(),
            vault_a
                .single(&KeyName::Sealing(Purpose::Settings))
                .unwrap(),
            vault_a.single(&KeyName::Sealing(Purpose::State)).unwrap(),
        ];
        assert!(matches!(
            WindowKeysBundle::new(true, db, dup),
            Err(WindowKeysError::InvalidKeys)
        ));

        // CutDrives is not one of the 5 port purposes.
        let db = vault_a.single(&KeyName::Database).unwrap();
        let bad_purpose = [
            vault_a.single(&KeyName::Sealing(Purpose::Queue)).unwrap(),
            vault_a.single(&KeyName::Sealing(Purpose::Plan)).unwrap(),
            vault_a.single(&KeyName::Sealing(Purpose::Draft)).unwrap(),
            vault_a
                .single(&KeyName::Sealing(Purpose::Settings))
                .unwrap(),
            vault_a
                .single(&KeyName::Sealing(Purpose::CutDrives))
                .unwrap(),
        ];
        assert!(matches!(
            WindowKeysBundle::new(true, db, bad_purpose),
            Err(WindowKeysError::InvalidKeys)
        ));

        // Mismatched header from another vault.
        let db = vault_a.single(&KeyName::Database).unwrap();
        let mixed = [
            vault_a.single(&KeyName::Sealing(Purpose::Queue)).unwrap(),
            vault_a.single(&KeyName::Sealing(Purpose::Plan)).unwrap(),
            vault_a.single(&KeyName::Sealing(Purpose::Draft)).unwrap(),
            vault_a
                .single(&KeyName::Sealing(Purpose::Settings))
                .unwrap(),
            vault_b.single(&KeyName::Sealing(Purpose::State)).unwrap(),
        ];
        assert!(matches!(
            WindowKeysBundle::new(true, db, mixed),
            Err(WindowKeysError::InvalidKeys)
        ));
    }

    #[test]
    fn read_from_rejects_empty_truncated_and_trailing_pipes() {
        let vault = make_vault();
        let valid = bundle_from(&vault, false).encode();

        let mut cursor = std::io::Cursor::new(valid.as_slice());
        let decoded = WindowKeysBundle::read_from(&mut cursor).unwrap();
        assert!(!decoded.starts_locked());

        let mut empty = std::io::Cursor::new(&[][..]);
        assert_eq!(
            WindowKeysBundle::read_from(&mut empty).unwrap_err(),
            WindowKeysError::FrameLength
        );

        let mut extra = valid.to_vec();
        extra.push(0);
        let mut cursor = std::io::Cursor::new(extra.as_slice());
        assert_eq!(
            WindowKeysBundle::read_from(&mut cursor).unwrap_err(),
            WindowKeysError::FrameLength
        );
    }
}
