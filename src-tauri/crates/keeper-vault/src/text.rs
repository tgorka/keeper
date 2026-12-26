//! The text forms of `P` and `R` (paragraphs 5 and 37). Only the canonical
//! form is read: what was read is written again and compared.

use data_encoding::{BASE32_NOPAD, BASE64URL_NOPAD};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::error::TextError;
use crate::secret::{EntryKey, RecoveryKey, Secret};

const ENTRY_LEN: usize = 43;
const RECOVERY_LEN: usize = 58;
const GROUP: usize = 5;
/// Eleven groups of five and one of three, with a hyphen between two.
const RECOVERY_GROUPED_LEN: usize = RECOVERY_LEN + (RECOVERY_LEN - 1) / GROUP;
const SUM_LEN: usize = 4;

impl EntryKey {
    /// 43 characters of base64url without padding.
    pub fn text(&self) -> Zeroizing<String> {
        let mut text = Zeroizing::new(String::with_capacity(ENTRY_LEN));
        BASE64URL_NOPAD.encode_append(self.0.expose(), &mut text);
        text
    }

    /// Reads the text form. White space around it is dropped, for it is pasted
    /// or filled in; anything else that is not canonical is refused.
    pub fn read(text: &str) -> Result<Self, TextError> {
        let text = text.trim_matches([' ', '\t', '\r', '\n', '\x0b', '\x0c']);
        if text.len() != ENTRY_LEN {
            return Err(TextError::Form);
        }
        let mut secret = Secret::blank();
        BASE64URL_NOPAD
            .decode_mut(text.as_bytes(), secret.expose_mut())
            .map_err(|_| TextError::Form)?;
        let key = Self(secret);
        if same(&key.text(), text) {
            Ok(key)
        } else {
            Err(TextError::Form)
        }
    }
}

impl RecoveryKey {
    /// 58 characters of Base32 in groups of five with hyphens between them,
    /// the last group of three. They carry a check sum, for they are typed.
    pub fn text(&self) -> Zeroizing<String> {
        let plain = self.ungrouped();
        let mut text = Zeroizing::new(String::with_capacity(RECOVERY_GROUPED_LEN));
        for (at, letter) in plain.chars().enumerate() {
            if at > 0 && at % GROUP == 0 {
                text.push('-');
            }
            text.push(letter);
        }
        text
    }

    /// Reads the text form, grouped as [`Self::text`] writes it or not grouped
    /// at all.
    pub fn read(text: &str) -> Result<Self, TextError> {
        let plain = match text.len() {
            RECOVERY_LEN => Zeroizing::new(text.as_bytes().to_vec()),
            RECOVERY_GROUPED_LEN => ungroup(text.as_bytes())?,
            _ => return Err(TextError::Form),
        };
        let mut payload = Zeroizing::new([0u8; 32 + SUM_LEN]);
        BASE32_NOPAD
            .decode_mut(&plain, payload.as_mut_slice())
            .map_err(|_| TextError::Form)?;
        let (secret, sum) = payload.split_first_chunk::<32>().ok_or(TextError::Form)?;
        let key = Self(Secret::copied(secret));
        if !bool::from(sum.ct_eq(key.sum().as_slice())) {
            return Err(TextError::Sum);
        }
        if bool::from(key.ungrouped().as_bytes().ct_eq(&plain)) {
            Ok(key)
        } else {
            Err(TextError::Form)
        }
    }

    pub(crate) fn ungrouped(&self) -> Zeroizing<String> {
        let mut payload = Zeroizing::new([0u8; 32 + SUM_LEN]);
        payload[..32].copy_from_slice(self.0.expose());
        payload[32..].copy_from_slice(self.sum().as_slice());
        let mut text = Zeroizing::new(String::with_capacity(RECOVERY_LEN));
        BASE32_NOPAD.encode_append(payload.as_slice(), &mut text);
        text
    }

    pub(crate) fn sum(&self) -> Zeroizing<[u8; SUM_LEN]> {
        let mut hash = Sha256::new();
        hash.update(self.0.expose());
        let mut digest = Secret::blank();
        hash.finalize_into(digest.expose_mut().into());
        let mut sum = Zeroizing::new([0; SUM_LEN]);
        sum.copy_from_slice(&digest.expose()[..SUM_LEN]);
        sum
    }
}

fn ungroup(grouped: &[u8]) -> Result<Zeroizing<Vec<u8>>, TextError> {
    let mut plain = Zeroizing::new(Vec::with_capacity(RECOVERY_LEN));
    for (at, byte) in grouped.iter().enumerate() {
        let hyphen = at % (GROUP + 1) == GROUP;
        if hyphen != (*byte == b'-') {
            return Err(TextError::Form);
        }
        if !hyphen {
            plain.push(*byte);
        }
    }
    Ok(plain)
}

fn same(one: &str, other: &str) -> bool {
    one.as_bytes().ct_eq(other.as_bytes()).into()
}
