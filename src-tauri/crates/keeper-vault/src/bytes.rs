//! The notation of the format (paragraphs 1 and 2): big-endian integers,
//! `L(x)` for a length and its bytes, `F(x, …)` for several of them in order.
//! Nothing is read past its end and nothing may be left over.

use crate::error::{Bounds, FormatError};

/// Takes a byte string apart from the front.
pub(crate) struct Take<'a>(&'a [u8]);

impl<'a> Take<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub(crate) fn bytes(&mut self, count: usize) -> Result<&'a [u8], FormatError> {
        let (taken, rest) = self
            .0
            .split_at_checked(count)
            .ok_or(FormatError::Malformed)?;
        self.0 = rest;
        Ok(taken)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N], FormatError> {
        let (taken, rest) = self
            .0
            .split_first_chunk::<N>()
            .ok_or(FormatError::Malformed)?;
        self.0 = rest;
        Ok(*taken)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, FormatError> {
        Ok(u8::from_be_bytes(self.array()?))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, FormatError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    pub(crate) fn u64(&mut self) -> Result<u64, FormatError> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    /// A counter: never 0 and never at its greatest value (paragraphs 38, 63).
    pub(crate) fn counter(&mut self) -> Result<u64, FormatError> {
        match self.u64()? {
            0 | u64::MAX => Err(FormatError::Malformed),
            count => Ok(count),
        }
    }

    /// `L(x)`.
    pub(crate) fn prefixed(&mut self) -> Result<&'a [u8], FormatError> {
        let length = usize::try_from(self.u32()?).map_err(|_| FormatError::Malformed)?;
        self.bytes(length)
    }

    pub(crate) fn magic(&mut self, expected: &[u8; 4]) -> Result<(), FormatError> {
        if &self.array::<4>()? == expected {
            Ok(())
        } else {
            Err(FormatError::Malformed)
        }
    }

    pub(crate) fn version(&mut self, expected: u8) -> Result<(), FormatError> {
        if self.u8()? == expected {
            Ok(())
        } else {
            Err(FormatError::Unknown)
        }
    }

    pub(crate) fn end(self) -> Result<(), FormatError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(FormatError::Malformed)
        }
    }
}

/// The next value of a counter, unless that would be its greatest one, which
/// is refused when read.
pub(crate) fn raised(count: u64) -> Result<u64, Bounds> {
    count
        .checked_add(1)
        .filter(|next| *next != u64::MAX)
        .ok_or(Bounds)
}

/// Appends `L(x)`.
pub(crate) fn put_prefixed(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Bounds> {
    let length = u32::try_from(bytes.len()).map_err(|_| Bounds)?;
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

/// `F(x, …)`.
pub(crate) fn joined(parts: &[&[u8]]) -> Result<Vec<u8>, Bounds> {
    let mut out = Vec::with_capacity(parts.iter().map(|part| part.len() + 4).sum());
    for part in parts {
        put_prefixed(&mut out, part)?;
    }
    Ok(out)
}
