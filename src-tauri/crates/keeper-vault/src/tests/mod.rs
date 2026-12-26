//! The tests of the format's section "Tests that must fail closed"
//! (paragraphs 30 to 35 and 62). Every key in them is made up.
#![allow(clippy::unwrap_used)]

mod bytes_turned;
mod disk;
mod envelope_rules;
mod grants;
mod hands;
mod kills;
mod on_disk;
mod pairs;
mod policies;
mod recoveries;
mod sealed_files;
mod silence;
mod texts;
mod vectors;

use crate::error::RandomFailed;
use crate::random::Random;
use crate::secret::{EntryKey, PersonKey, RecoveryKey, Secret};
use crate::{CutOff, Folders, Noted, Platform, Protection, Question, Unlocked, VaultError};
use disk::{Sim, World};

/// A repeatable source of bytes that never gives the same ones twice
/// (splitmix64). It also picks the cases of the property tests: a case that
/// fails is found again by its seed, which each of them prints.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(limit).unwrap()).unwrap()
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
}

impl Random for Dice {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), RandomFailed> {
        for byte in out {
            *byte = self.next().to_be_bytes()[0];
        }
        Ok(())
    }
}

/// Gives the bytes it was made with, and then fails.
struct Given(Vec<u8>);

impl Random for Given {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), RandomFailed> {
        if self.0.len() < out.len() {
            return Err(RandomFailed);
        }
        let rest = self.0.split_off(out.len());
        out.copy_from_slice(&self.0);
        self.0 = rest;
        Ok(())
    }
}

fn entry(byte: u8) -> EntryKey {
    EntryKey(Secret::copied(&[byte; 32]))
}

fn recovery(byte: u8) -> RecoveryKey {
    RecoveryKey(Secret::copied(&[byte; 32]))
}

/// What a refusal said. The types that hold secrets have no `Debug`, so
/// `unwrap_err` cannot be used on them.
fn refused<T, E>(result: Result<T, E>) -> E {
    match result {
        Ok(_) => panic!("this had to be refused"),
        Err(error) => error,
    }
}

type Simulated = Protection<Sim, Sim, Dice>;

fn protection(world: &World, platform: Platform, seed: u64) -> Simulated {
    let [envelopes, latches] = world.folders();
    let folders = Folders { envelopes, latches };
    Protection::with_random(platform, folders, Dice(seed))
}

/// A protected Linux installation with the keys `entry(4)` and `recovery(5)`.
fn protected() -> (World, Simulated, Unlocked) {
    protected_on(Platform::Linux)
}

fn protected_on(platform: Platform) -> (World, Simulated, Unlocked) {
    let world = World::default();
    let mut protection = protection(&world, platform, 1);
    let unlocked = protection.create(&entry(4), &recovery(5), false).unwrap();
    (world, protection, unlocked)
}

fn by_entry<E: crate::Folder, L: crate::Folder, R: Random>(
    protection: &mut Protection<E, L, R>,
    byte: u8,
) -> Result<Unlocked, VaultError> {
    protection.unlock(&PersonKey::Entry(&entry(byte)))
}

fn by_recovery<E: crate::Folder, L: crate::Folder, R: Random>(
    protection: &mut Protection<E, L, R>,
    byte: u8,
) -> Result<Unlocked, VaultError> {
    protection.unlock(&PersonKey::Recovery(&recovery(byte)))
}

/// Whether it locks, what it asks, and whether it was written.
fn parts(noted: Noted) -> (bool, Option<Question>, Result<(), VaultError>) {
    match noted {
        Noted::Lock { question, written } => (true, question, written),
        Noted::Stay { question, written } => (false, question, written),
    }
}

fn cut_parts(cut: CutOff) -> (bool, Result<(), VaultError>) {
    match cut {
        CutOff::Lock { written } => (true, written),
        CutOff::Stay { written } => (false, written),
    }
}
