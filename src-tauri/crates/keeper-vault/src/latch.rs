//! The latch (paragraph 20): it lies outside the data directory and says that
//! something is protected, by which root, and the highest sequence written.

use crate::bytes::Take;
use crate::crypto;
use crate::envelope::Header;
use crate::error::{Bounds, FormatError};
use crate::keys;
use crate::secret::Secret;

const MAGIC: &[u8; 4] = b"KLAT";
const VERSION: u8 = 1;
pub(crate) const LEN: usize = 4 + 1 + Header::LEN + 8 + 32;

pub(crate) struct Latch {
    pub(crate) header: Header,
    pub(crate) seq: u64,
    fits: bool,
}

impl Latch {
    pub(crate) fn make(root: &Secret, header: &Header, seq: u64) -> Result<Vec<u8>, Bounds> {
        let mut out = Vec::with_capacity(LEN);
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&header.bytes());
        out.extend_from_slice(&seq.to_be_bytes());
        let mac = crypto::mac(&key(root, header)?, &out)?;
        out.extend_from_slice(&mac);
        Ok(out)
    }

    /// Reads the structure without verifying the MAC (before `K` is known,
    /// paragraphs 14, 20, 73, 75): header and sequence only.
    pub(crate) fn parse_unverified(bytes: &[u8]) -> Result<(Header, u64), FormatError> {
        let mut take = Take::new(bytes);
        take.magic(MAGIC)?;
        take.version(VERSION)?;
        let header = Header::take(&mut take)?;
        let seq = take.counter()?;
        let _mac: [u8; 32] = take.array()?;
        take.end()?;
        Ok((header, seq))
    }

    /// Reads the structure and says whether `root` made it for `header`.
    pub(crate) fn read(bytes: &[u8], root: &Secret, header: &Header) -> Result<Self, FormatError> {
        let (named, seq) = Self::parse_unverified(bytes)?;
        let mac_start = bytes.len() - 32;
        let body = &bytes[..mac_start];
        let mac: [u8; 32] = bytes[mac_start..]
            .try_into()
            .map_err(|_| FormatError::Malformed)?;
        let fits = named == *header
            && key(root, header).is_ok_and(|key| crypto::mac_fits(&key, body, &mac));
        Ok(Self {
            header: named,
            seq,
            fits,
        })
    }

    /// The highest sequence written, if this latch belongs to the root.
    pub(crate) fn proven_seq(&self) -> Option<u64> {
        self.fits.then_some(self.seq)
    }
}

fn key(root: &Secret, header: &Header) -> Result<Secret, Bounds> {
    keys::below(root, header, "latch", &[])
}
