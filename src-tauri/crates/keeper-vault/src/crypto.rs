//! `AE`, `MAC` and `D` of paragraph 6, and nothing else of cryptography.

use chacha20poly1305::aead::{AeadInOut, KeyInit};
use chacha20poly1305::{Tag, XChaCha20Poly1305, XNonce};
use hmac::digest::FixedOutput;
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::bytes::joined;
use crate::error::Bounds;
use crate::secret::Secret;

const CONTEXT: &[u8] = b"keeper/rest/v1";

/// `D(salt, input, label, rest …)`: HKDF-SHA256 (RFC 5869) with one block of
/// output. It is written out over HMAC, whose state is wiped, because the
/// `hkdf` crate leaves the extracted key and every result on the stack. The
/// tests compare it with that crate.
pub(crate) fn derive(
    salt: &[u8],
    input: &Secret,
    label: &str,
    rest: &[&[u8]],
) -> Result<Secret, Bounds> {
    let mut parts = vec![CONTEXT, label.as_bytes()];
    parts.extend_from_slice(rest);
    expand(&extract(salt, input)?, &joined(&parts)?)
}

fn extract(salt: &[u8], input: &Secret) -> Result<Secret, Bounds> {
    secret_mac(salt, &[input.expose().as_slice()])
}

/// The first block, `T(1) = HMAC(PRK, info | 0x01)`: all that 32 bytes need.
fn expand(extracted: &Secret, info: &[u8]) -> Result<Secret, Bounds> {
    secret_mac(extracted.expose(), &[info, &[1]])
}

/// A MAC that is itself a key: written where it will lie, and nowhere else.
fn secret_mac(key: &[u8], parts: &[&[u8]]) -> Result<Secret, Bounds> {
    let mut out = Secret::blank();
    keyed(key, parts)?.finalize_into(out.expose_mut().into());
    Ok(out)
}

fn keyed(key: &[u8], parts: &[&[u8]]) -> Result<Hmac<Sha256>, Bounds> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| Bounds)?;
    for part in parts {
        mac.update(part);
    }
    Ok(mac)
}

pub(crate) fn mac(key: &Secret, message: &[u8]) -> Result<[u8; 32], Bounds> {
    let mac = keyed(key.expose(), &[message])?;
    Ok(mac.finalize().into_bytes().into())
}

/// Whether `expected` is the MAC of `message`, in constant time.
pub(crate) fn mac_fits(key: &Secret, message: &[u8], expected: &[u8; 32]) -> bool {
    keyed(key.expose(), &[message]).is_ok_and(|mac| mac.verify_slice(expected).is_ok())
}

/// Encrypts `buffer` where it lies and answers the tag.
pub(crate) fn seal(
    key: &Secret,
    nonce: &[u8; 24],
    associated: &[u8],
    buffer: &mut [u8],
) -> Result<[u8; 16], Bounds> {
    XChaCha20Poly1305::new_from_slice(key.expose())
        .map_err(|_| Bounds)?
        .encrypt_inout_detached(&XNonce::from(*nonce), associated, buffer.into())
        .map(Into::into)
        .map_err(|_| Bounds)
}

/// Checks the tag, and only then decrypts `buffer` where it lies.
pub(crate) fn open(
    key: &Secret,
    nonce: &[u8; 24],
    associated: &[u8],
    buffer: &mut [u8],
    tag: &[u8; 16],
) -> bool {
    XChaCha20Poly1305::new_from_slice(key.expose()).is_ok_and(|cipher| {
        cipher
            .decrypt_inout_detached(
                &XNonce::from(*nonce),
                associated,
                buffer.into(),
                &Tag::from(*tag),
            )
            .is_ok()
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use hkdf::Hkdf;

    use super::*;
    use crate::random::{Random, SystemRandom};

    /// Against the crate that is not used, over salts and texts of any length.
    #[test]
    fn the_derivation_is_hkdf() {
        for length in 0..300 {
            let mut salt = vec![0; length];
            let mut info = vec![0; 299 - length];
            SystemRandom.fill(&mut salt).unwrap();
            SystemRandom.fill(&mut info).unwrap();
            let input = Secret::random(&mut SystemRandom).unwrap();
            let mut expected = [0; 32];
            Hkdf::<Sha256>::new(Some(&salt), input.expose())
                .expand(&info, &mut expected)
                .unwrap();
            let key = expand(&extract(&salt, &input).unwrap(), &info).unwrap();
            assert_eq!(key.expose(), &expected, "{length}");
        }
    }
}
