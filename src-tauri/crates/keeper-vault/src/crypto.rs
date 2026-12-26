//! `AE`, `MAC` and `D` of paragraph 6, and nothing else of cryptography.

use chacha20poly1305::aead::{AeadInOut, KeyInit};
use chacha20poly1305::{Tag, XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::bytes::joined;
use crate::error::Bounds;
use crate::secret::Secret;

const CONTEXT: &[u8] = b"keeper/rest/v1";

/// `D(salt, input, label, rest …)`.
pub(crate) fn derive(
    salt: &[u8],
    input: &Secret,
    label: &str,
    rest: &[&[u8]],
) -> Result<Secret, Bounds> {
    let mut parts = vec![CONTEXT, label.as_bytes()];
    parts.extend_from_slice(rest);
    let info = joined(&parts)?;
    let mut key = Secret::blank();
    Hkdf::<Sha256>::new(Some(salt), input.expose())
        .expand(&info, key.expose_mut())
        .map_err(|_| Bounds)?;
    Ok(key)
}

fn keyed(key: &Secret, message: &[u8]) -> Result<Hmac<Sha256>, Bounds> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.expose()).map_err(|_| Bounds)?;
    mac.update(message);
    Ok(mac)
}

pub(crate) fn mac(key: &Secret, message: &[u8]) -> Result<[u8; 32], Bounds> {
    Ok(keyed(key, message)?.finalize().into_bytes().into())
}

/// Whether `expected` is the MAC of `message`, in constant time.
pub(crate) fn mac_fits(key: &Secret, message: &[u8], expected: &[u8; 32]) -> bool {
    keyed(key, message).is_ok_and(|mac| mac.verify_slice(expected).is_ok())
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
