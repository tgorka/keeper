//! The keys below `K` (paragraphs 8 and 24), each a type of its own: a
//! database's key cannot seal a file, and a sealing key opens no database.

use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use zeroize::Zeroizing;

use crate::crypto;
use crate::envelope::Header;
use crate::error::Bounds;
use crate::secret::Secret;

/// `DK(label, rest …)`.
pub(crate) fn below(
    root: &Secret,
    header: &Header,
    label: &str,
    rest: &[&[u8]],
) -> Result<Secret, Bounds> {
    let named = header.bytes();
    let mut parts = vec![named.as_slice()];
    parts.extend_from_slice(rest);
    crypto::derive(&header.salt(), root, label, &parts)
}

/// Which closed folder something belongs to. Not a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FolderId(pub [u8; 16]);

/// The one key of all databases.
pub struct DatabaseKey(pub(crate) Secret);

impl DatabaseKey {
    /// SQLCipher's raw key: `x'` and 64 lower-case hexadecimal digits and `'`.
    pub fn raw(&self) -> Zeroizing<String> {
        let mut text = Zeroizing::new(String::with_capacity(67));
        text.push_str("x'");
        HEXLOWER.encode_append(self.0.expose(), &mut text);
        text.push('\'');
        text
    }
}

/// The password of one closed folder.
pub struct FolderPassword(pub(crate) Secret);

impl FolderPassword {
    /// What goes to gocryptfs through a pipe: base64url without padding and
    /// one line feed.
    pub fn line(&self) -> Zeroizing<String> {
        let mut text = Zeroizing::new(String::with_capacity(44));
        BASE64URL_NOPAD.encode_append(self.0.expose(), &mut text);
        text.push('\n');
        text
    }
}

/// SQLCipher's salt for one store, where it cannot be kept in the file. Not a
/// secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SqlcipherSalt(pub(crate) [u8; 16]);

impl SqlcipherSalt {
    pub fn bytes(&self) -> [u8; 16] {
        self.0
    }
}

/// The key of the migration's journal. The format says no more of it, so all it
/// can do is to prove that a record is keeper's own.
pub struct JournalKey(pub(crate) Secret);

/// The key that hides the names of a phone's cache. The format says no more of
/// it, so all it can do is to turn a name into 32 bytes.
pub struct CacheNameKey(pub(crate) Secret);

impl JournalKey {
    pub fn mac(&self, record: &[u8]) -> Result<[u8; 32], Bounds> {
        crypto::mac(&self.0, record)
    }

    pub fn fits(&self, record: &[u8], mac: &[u8; 32]) -> bool {
        crypto::mac_fits(&self.0, record, mac)
    }
}

impl CacheNameKey {
    pub fn hidden(&self, name: &[u8]) -> Result<[u8; 32], Bounds> {
        crypto::mac(&self.0, name)
    }
}
