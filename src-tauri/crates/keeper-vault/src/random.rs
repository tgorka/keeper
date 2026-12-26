//! Where random bytes come from (paragraph 3): the system, or what a test
//! gives in.

use crate::error::RandomFailed;

/// A source of random bytes. A source that fails ends what was asked.
pub trait Random {
    /// Fills all of `out`, or fails.
    fn fill(&mut self, out: &mut [u8]) -> Result<(), RandomFailed>;
}

/// The system's own random source.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemRandom;

impl Random for SystemRandom {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), RandomFailed> {
        getrandom::fill(out).map_err(|_| RandomFailed)
    }
}

pub(crate) fn array<const N: usize>(random: &mut dyn Random) -> Result<[u8; N], RandomFailed> {
    let mut out = [0; N];
    random.fill(&mut out)?;
    Ok(out)
}
