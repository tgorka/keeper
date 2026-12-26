//! Envelope and latch on the disk: what stands there, how it is opened, and
//! the one order it is written in (paragraphs 14, 20, 21, 48 to 50).
//!
//! Every write is the same: the new file beside the old one, synced, read
//! again from the disk and opened, the present one kept as the previous, then
//! the rename and a sync of the folder. First the envelope, then the latch.
//! Ended between any two steps, the old state or the new one stands.

use std::io;

use crate::bytes::{raised, Take};
use crate::envelope::{
    self, Envelope, HardwareDraft, Header, Kind, NewHardware, Platform, Slot, SlotHead, SlotId,
};
use crate::error::{Bounds, FormatError, Recovery, VaultError};
use crate::folder::{stands, write_beside, Folder, UNFINISHED};
use crate::latch::{self, Latch};
use crate::policy::{Limits, Policy, Question, Verdict};
use crate::random::{Random, SystemRandom};
use crate::secret::{EntryKey, RecoveryKey, Secret, WayIn};
use crate::vault::{Again, NewRoot, Presence, Vault};

/// One file and the one before it.
struct Place {
    present: &'static str,
    previous: &'static str,
    most: usize,
}

const ENVELOPE: Place = Place {
    present: "envelope",
    previous: "envelope.previous",
    most: envelope::MOST,
};
const LATCH: Place = Place {
    present: "latch",
    previous: "latch.previous",
    most: latch::LEN,
};

/// What stands on the disk, before any key is known (paragraph 48).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Nothing is protected and nothing ever was.
    Never,
    /// There is an envelope to open.
    Protected,
    /// Something is protected, and its envelope is missing.
    Recovery,
}

/// How the latch was found at an unlock. A person is told of anything but
/// [`Self::Fitting`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LatchFound {
    Fitting,
    /// It was missing. Protection stands; the latch is written again.
    Missing,
    /// A write had ended between envelope and latch. It is written again.
    Behind,
}

/// A completed unlock.
pub struct Unlocked {
    pub vault: Vault,
    pub presence: Presence,
    pub latch: LatchFound,
}

/// What became of a decision to lock or to change the policy.
///
/// This is no `Result` on purpose. A lock is carried out whether it could be
/// noted or not, so it must not get lost with a `?` (paragraph 70).
#[must_use = "a lock that was decided has to be carried out"]
pub struct Noted {
    /// Everything locks now, whatever `written` says.
    pub locks: bool,
    /// What only a person at this device may allow, while it stands.
    pub question: Option<Question>,
    /// Whether it is on the disk. If not, the vault keeps it, it holds all the
    /// same, and the next write tries again.
    pub written: Result<(), VaultError>,
}

/// Which envelope a person chose to recover from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source<'a> {
    /// The one that stands, although the latch does not fit it.
    Present,
    /// The one before it.
    Previous,
    /// One from a recovery bundle.
    Given(&'a [u8]),
}

/// The latch against an open envelope.
enum LatchState {
    Missing,
    /// Of this root, with the highest sequence written.
    Proven(u64),
    /// Damaged or of another root; which one it names, if that can be read.
    Differs(Option<Header>),
}

/// The envelope and the latch of one installation, in their two folders. The
/// second lies outside the data directory.
///
/// One process holds it, and one thread at a time writes.
pub struct Protection<E, L, R = SystemRandom> {
    platform: Platform,
    envelopes: E,
    latches: L,
    random: R,
}

impl<E: Folder, L: Folder> Protection<E, L> {
    pub fn new(platform: Platform, envelopes: E, latches: L) -> Self {
        Self::with_random(platform, envelopes, latches, SystemRandom)
    }
}

impl<E: Folder, L: Folder, R: Random> Protection<E, L, R> {
    pub fn with_random(platform: Platform, envelopes: E, latches: L, random: R) -> Self {
        Self {
            platform,
            envelopes,
            latches,
            random,
        }
    }

    /// What stands here. Every entry point asks this before it makes a file.
    /// `encrypted_store_found` is what the caller saw of the stores themselves.
    /// An error never means "not protected".
    pub fn standing(&self, encrypted_store_found: bool) -> Result<Standing, VaultError> {
        if stands(&self.envelopes, ENVELOPE.present)? {
            return Ok(Standing::Protected);
        }
        // A previous file alone is no state this crate leaves behind, so it
        // counts as a sign that something was protected.
        let protected = encrypted_store_found
            || stands(&self.latches, LATCH.present)?
            || stands(&self.envelopes, ENVELOPE.previous)?
            || stands(&self.latches, LATCH.previous)?;
        Ok(if protected {
            Standing::Recovery
        } else {
            Standing::Never
        })
    }

    /// The envelope, its structure checked and nothing more: what a phone reads
    /// before it asks its hardware.
    pub fn envelope(&self) -> Result<Envelope, VaultError> {
        match self.envelopes.read(ENVELOPE.present, ENVELOPE.most + 1)? {
            Some(bytes) => self.parse(&bytes, ENVELOPE.present),
            None if self.standing(false)? == Standing::Never => Err(VaultError::NotProtected),
            None => Err(Recovery::EnvelopeMissing.into()),
        }
    }

    /// Protects a new installation. `entry` and `recovery` are the keys as they
    /// came back from the person, not as they were shown: that is the proof
    /// that both were kept.
    pub fn create(
        &mut self,
        entry: &EntryKey,
        recovery: &RecoveryKey,
        encrypted_store_found: bool,
    ) -> Result<Unlocked, VaultError> {
        if self.standing(encrypted_store_found)? != Standing::Never {
            return Err(VaultError::AlreadyProtected);
        }
        let new = NewRoot::first(self.platform, entry, recovery, &mut self.random)?;
        self.write_root(new)
    }

    /// Opens the envelope with one way in. Structure, slot, MAC and latch hold,
    /// in this order, or no key is given out and no file is changed.
    pub fn unlock(&mut self, way: &WayIn) -> Result<Unlocked, VaultError> {
        let envelope = self.envelope()?;
        let (_, _, root) = envelope.unwrap(way).ok_or(VaultError::KeyRefused)?;
        if !envelope.mac_fits(&root) {
            return Err(Recovery::EnvelopeDamaged.into());
        }
        let latch = match self.latch(&root, &envelope.header)? {
            LatchState::Missing => LatchFound::Missing,
            LatchState::Proven(seq) if seq == envelope.seq => LatchFound::Fitting,
            LatchState::Proven(seq) if seq < envelope.seq => LatchFound::Behind,
            LatchState::Proven(_) => return Err(Recovery::EnvelopeOlder.into()),
            LatchState::Differs(_) => return Err(Recovery::LatchDiffers.into()),
        };
        let mut vault = Vault {
            platform: self.platform,
            envelope,
            root,
            latch_due: latch != LatchFound::Fitting,
            unwritten: None,
        };
        self.try_latch(&mut vault);
        Ok(unlocked(vault, latch))
    }

    /// Opens an envelope although the state calls for recovery, because a
    /// person chose which one. It is written again above every sequence that is
    /// proven, and then the latch.
    ///
    /// Refused while the present envelope stands, and refused when it would go
    /// back to an earlier root: a backup of one is opened with a
    /// [`Protection`] over folders of its own (paragraph 74).
    pub fn recover(&mut self, source: Source, way: &WayIn) -> Result<Unlocked, VaultError> {
        if matches!(way, WayIn::Hardware(_)) {
            return Err(VaultError::KeyNeeded);
        }
        let present = self.envelopes.read(ENVELOPE.present, ENVELOPE.most + 1)?;
        let chosen = match source {
            Source::Present => {
                let present = present.as_ref().ok_or(Recovery::EnvelopeMissing)?;
                self.parse(present, ENVELOPE.present)?
            }
            Source::Previous => {
                let previous = self.envelopes.read(ENVELOPE.previous, ENVELOPE.most + 1)?;
                self.parse(
                    &previous.ok_or(Recovery::EnvelopeMissing)?,
                    ENVELOPE.previous,
                )?
            }
            Source::Given(bytes) => self.parse(bytes, "recovery bundle")?,
        };
        let (_, _, root) = chosen.unwrap(way).ok_or(VaultError::KeyRefused)?;
        if !chosen.mac_fits(&root) {
            return Err(Recovery::EnvelopeDamaged.into());
        }

        let latch = match self.latch(&root, &chosen.header) {
            // The person chose a recovery: a latch that cannot be read is one
            // that does not fit.
            Err(VaultError::Io(_)) => LatchState::Differs(None),
            state => state?,
        };
        let latch_seq = match latch {
            LatchState::Proven(seq) => Some(seq),
            LatchState::Missing | LatchState::Differs(None) => None,
            LatchState::Differs(Some(named)) => {
                same_or_later(&chosen.header, &named, source)?;
                None
            }
        };
        let (present_seq, keep) = match source {
            Source::Present => {
                let stands = matches!(latch, LatchState::Missing)
                    || latch_seq.is_some_and(|seq| seq <= chosen.seq);
                if stands {
                    return Err(VaultError::NothingToRecover);
                }
                (Some(chosen.seq), true)
            }
            Source::Previous | Source::Given(_) => {
                let seq = match &present {
                    None => None,
                    Some(bytes) => {
                        self.what_present_is_worth(bytes, &chosen, &root, latch_seq.is_some())?
                    }
                };
                // A damaged one must not push out the previous one.
                (seq, seq.is_some())
            }
        };

        let highest = [Some(chosen.seq), latch_seq, present_seq]
            .into_iter()
            .flatten()
            .max()
            .ok_or(Bounds)?;
        let next = Envelope::make(
            self.platform,
            chosen.header,
            &chosen.slots,
            raised(highest)?,
            &chosen.policy,
            &root,
        )?;
        let mut vault = Vault {
            platform: self.platform,
            envelope: next,
            root,
            latch_due: true,
            unwritten: None,
        };
        self.write_envelope(&vault.envelope, &vault.root, &[], keep)?;
        self.write_latch(&mut vault, false)?;
        Ok(unlocked(vault, LatchFound::Fitting))
    }

    /// The key of the password entry or the recovery key, given again: opens
    /// the envelope as it stands on the disk now.
    pub fn give_again(&self, vault: &Vault, way: &WayIn) -> Result<Again, VaultError> {
        if matches!(way, WayIn::Hardware(_)) {
            return Err(VaultError::KeyNeeded);
        }
        let envelope = self.envelope()?;
        if envelope.header != *vault.header() {
            return Err(VaultError::MovedOn);
        }
        let (slot, kind, root) = envelope.unwrap(way).ok_or(VaultError::KeyRefused)?;
        if !(root.same(&vault.root) && envelope.mac_fits(&root)) {
            return Err(Recovery::EnvelopeDamaged.into());
        }
        Ok(Again {
            root: envelope.header.root,
            slot,
            kind,
        })
    }

    /// Writes what is still due: a policy that could not be noted, and the
    /// latch. A caller does it when there may be room again.
    pub fn mend(&mut self, vault: &mut Vault) -> Result<(), VaultError> {
        self.write_due_policy(vault)?;
        self.mend_latch(vault)
    }

    /// The policy alone: a latch that fails after it stays due.
    fn write_due_policy(&mut self, vault: &mut Vault) -> Result<(), VaultError> {
        let Some(due) = vault.unwritten else {
            return Ok(());
        };
        match self.look_again(vault) {
            // The write that seemed to fail did arrive.
            Err(VaultError::MovedOn) if *vault.policy() == due => Ok(()),
            looked => {
                looked?;
                self.change_policy(vault, &due)
            }
        }
    }

    // ---- ways in ----

    /// Adds a fresh password entry beside the present one. `key` is the one
    /// that came back from the person.
    pub fn add_entry(
        &mut self,
        vault: &mut Vault,
        key: &EntryKey,
        again: Again,
    ) -> Result<SlotId, VaultError> {
        let head = SlotHead::fresh(Kind::Entry, &mut self.random)?;
        self.add(vault, head, Vec::new(), &WayIn::Entry(key), again)
    }

    /// Adds a fresh recovery key beside the present one.
    pub fn add_recovery(
        &mut self,
        vault: &mut Vault,
        key: &RecoveryKey,
        again: Again,
    ) -> Result<SlotId, VaultError> {
        let head = SlotHead::fresh(Kind::Recovery, &mut self.random)?;
        self.add(vault, head, Vec::new(), &WayIn::Recovery(key), again)
    }

    /// Begins a hardware way in: its name in the hardware and what to seal.
    pub fn draft_hardware(&mut self, vault: &Vault) -> Result<HardwareDraft, VaultError> {
        if !matches!(self.platform, Platform::Android | Platform::Ios) {
            return Err(FormatError::OtherPlatform.into());
        }
        Ok(HardwareDraft {
            header: *vault.header(),
            head: SlotHead::fresh(Kind::Hardware, &mut self.random)?,
            secret: Secret::random(&mut self.random)?,
        })
    }

    /// Adds the hardware way in that the platform made its key for.
    pub fn add_hardware(
        &mut self,
        vault: &mut Vault,
        new: NewHardware,
        again: Again,
    ) -> Result<SlotId, VaultError> {
        if new.header != *vault.header() {
            return Err(VaultError::MovedOn);
        }
        let way = WayIn::Hardware(&new.key);
        self.add(vault, new.head, new.descriptor, &way, again)
    }

    /// Retires one of two password entries or recovery keys. `stays` is the
    /// other one, opened from the disk by [`Self::give_again`].
    pub fn retire(
        &mut self,
        vault: &mut Vault,
        slot: SlotId,
        stays: Again,
    ) -> Result<(), VaultError> {
        self.look_again(vault)?;
        check_again(vault, &stays)?;
        if slot == stays.slot || !vault.has(slot, stays.kind) {
            return Err(VaultError::NoSuchWay);
        }
        self.drop_slot(vault, slot)
    }

    /// Retires a hardware way in and answers its name in the hardware. Only now
    /// that the envelope without it is on the disk may that key be deleted, and
    /// the grant with it.
    pub fn retire_hardware(
        &mut self,
        vault: &mut Vault,
        slot: SlotId,
    ) -> Result<String, VaultError> {
        self.look_again(vault)?;
        if !vault.has(slot, Kind::Hardware) {
            return Err(VaultError::NoSuchWay);
        }
        let before = vault.envelope.aliases();
        self.drop_slot(vault, slot)?;
        let after = vault.envelope.aliases();
        before
            .into_iter()
            .find(|alias| !after.contains(alias))
            .ok_or(VaultError::NoSuchWay)
    }

    // ---- policy ----

    /// Writes what [`crate::judge`] decided, before anybody locks or asks.
    ///
    /// The order is no condition: if it cannot be written, `locks` is still
    /// true and the caller locks all the same. Until it is written the vault
    /// keeps it, so the same request does not lock twice; only when the vault
    /// goes before that can it lock once more.
    pub fn note(&mut self, vault: &mut Vault, verdict: &Verdict) -> Noted {
        let now = *vault.policy();
        let current = verdict.judged == now;
        let seen_ms = verdict.next.map_or(0, |next| next.lock_seen_ms);
        // Given twice, a verdict locks once.
        let locks = verdict.locks() && seen_ms > now.lock_seen_ms;
        let due = if current {
            verdict.next
        } else {
            // Judged over an earlier policy: the wish is judged again, but its
            // lock counts now and is not to come a second time.
            let seen = |policy| Policy {
                lock_seen_ms: seen_ms,
                ..policy
            };
            now.raised().ok().filter(|_| locks).map(seen)
        };
        vault.unwritten = due.or(vault.unwritten);
        let mut written = self.write_due_policy(vault);
        if !current && written.is_ok() {
            written = Err(VaultError::MovedOn);
        }
        let question = verdict.question();
        Noted {
            locks,
            question: question.filter(|question| question.stands(vault.policy())),
            written,
        }
    }

    /// A person's yes to a question, with a key given again.
    pub fn answer(
        &mut self,
        vault: &mut Vault,
        question: &Question,
        again: Again,
    ) -> Result<(), VaultError> {
        self.look_again(vault)?;
        check_again(vault, &again)?;
        if !question.stands(vault.policy()) {
            return Err(VaultError::QuestionOver);
        }
        let mut policy = vault.policy().raised()?;
        policy.limits = question.to();
        self.change_policy(vault, &policy)
    }

    /// New limits from this device's own window. A longer one needs a key given
    /// again.
    pub fn set_limits(
        &mut self,
        vault: &mut Vault,
        limits: Limits,
        again: Option<Again>,
    ) -> Result<(), VaultError> {
        self.look_again(vault)?;
        if !limits.in_bounds() {
            return Err(Bounds.into());
        }
        let now = vault.policy().limits;
        if limits == now {
            return Ok(());
        }
        if limits.looser_than(now) {
            check_again(vault, &again.ok_or(VaultError::KeyNeeded)?)?;
        }
        let mut policy = vault.policy().raised()?;
        policy.limits = limits;
        self.change_policy(vault, &policy)
    }

    /// Notes a new pairing. After a cut-off it needs a key given again and an
    /// enrolment that was not cut.
    pub fn enrol(
        &mut self,
        vault: &mut Vault,
        enrolment: [u8; 16],
        again: Option<Again>,
    ) -> Result<(), VaultError> {
        self.look_again(vault)?;
        let now = vault.policy();
        if enrolment == [0; 16] {
            return Err(VaultError::Pairing);
        }
        if now.cut != 0 {
            if enrolment == now.enrolment {
                return Err(VaultError::Pairing);
            }
            check_again(vault, &again.ok_or(VaultError::KeyNeeded)?)?;
        } else if enrolment == now.enrolment {
            return Ok(());
        }
        let mut policy = now.raised()?;
        policy.enrolment = enrolment;
        policy.cut = 0;
        self.change_policy(vault, &policy)
    }

    /// Notes a cut-off of this device's present pairing. `locks` is false when
    /// it was known already or belongs to another pairing. As with
    /// [`Self::note`], a cut-off that cannot be written locks all the same.
    pub fn cut_off(&mut self, vault: &mut Vault, enrolment: [u8; 16], number: u64) -> Noted {
        let now = *vault.policy();
        let mut noted = Noted {
            locks: false,
            question: None,
            written: Ok(()),
        };
        if now.enrolment() != Some(enrolment) || number == 0 {
            noted.written = Err(VaultError::Pairing);
        } else if number > now.cut {
            noted.locks = true;
            noted.written = now.raised().map_err(Into::into).and_then(|policy| {
                vault.unwritten = Some(Policy {
                    cut: number,
                    ..policy
                });
                self.write_due_policy(vault)
            });
        }
        noted
    }

    // ---- a new root ----

    /// Makes the next root, with fresh ways in. Nothing is written: the
    /// migration puts it with [`Self::write_new_root`] in folders of its own,
    /// or with [`Self::replace_root`] in the place of the present one.
    pub fn next_root<'k>(
        &mut self,
        vault: &Vault,
        entry: &'k EntryKey,
        recovery: &'k RecoveryKey,
        again: Again,
    ) -> Result<NewRoot<'k>, VaultError> {
        check_again(vault, &again)?;
        NewRoot::after(vault, entry, recovery, &mut self.random)
    }

    /// Writes a new root where nothing stands yet.
    pub fn write_new_root(&mut self, new: NewRoot) -> Result<Unlocked, VaultError> {
        if self.standing(false)? != Standing::Never {
            return Err(VaultError::AlreadyProtected);
        }
        self.write_root(new)
    }

    /// Writes the root after `vault`'s in its place. The envelope of the root
    /// before stays as the previous one.
    ///
    /// Ended between envelope and latch, the latch names the root before: the
    /// next unlock then asks for a recovery, and the new root's keys open
    /// [`Source::Present`]. A journal that names the root ([`NewRoot::header`])
    /// can compare it with [`Self::envelope`]'s before anybody gives a key, and
    /// word it as finishing the change of keys (paragraph 71).
    pub fn replace_root(
        &mut self,
        vault: &mut Vault,
        new: NewRoot,
    ) -> Result<Unlocked, VaultError> {
        self.look_again(vault)?;
        let (now, next) = (vault.header(), new.header());
        if next.installation != now.installation
            || raised(now.generation)? != next.generation
            || new.vault.seq() != raised(vault.seq())?
        {
            return Err(VaultError::MovedOn);
        }
        self.write_root(new)
    }

    // ---- the steps on the disk ----

    fn parse(&self, bytes: &[u8], file: &'static str) -> Result<Envelope, VaultError> {
        Envelope::parse(bytes, self.platform).map_err(|error| match error {
            FormatError::Malformed => Recovery::EnvelopeDamaged.into(),
            FormatError::Unknown => VaultError::OtherVersion { file },
            FormatError::OtherPlatform => error.into(),
        })
    }

    fn latch(&self, root: &Secret, header: &Header) -> Result<LatchState, VaultError> {
        let Some(bytes) = self.latches.read(LATCH.present, LATCH.most + 1)? else {
            return Ok(LatchState::Missing);
        };
        match Latch::read(&bytes, root, header) {
            Ok(latch) => Ok(latch
                .proven_seq()
                .map_or(LatchState::Differs(Some(latch.header)), LatchState::Proven)),
            Err(FormatError::Unknown) => Err(VaultError::OtherVersion {
                file: LATCH.present,
            }),
            Err(_) => Ok(LatchState::Differs(None)),
        }
    }

    /// The sequence of the present envelope if it is whole, `None` if it is
    /// damaged and may be replaced by `chosen`. An envelope that nobody can
    /// tell to be damaged is not replaced.
    fn what_present_is_worth(
        &self,
        bytes: &[u8],
        chosen: &Envelope,
        root: &Secret,
        latch_is_ours: bool,
    ) -> Result<Option<u64>, VaultError> {
        let present = match Envelope::parse(bytes, self.platform) {
            Err(FormatError::Unknown) => {
                return Err(VaultError::OtherVersion {
                    file: ENVELOPE.present,
                });
            }
            parsed => parsed.ok(),
        };
        let whole =
            present.filter(|present| present.header == chosen.header && present.mac_fits(root));
        if let Some(present) = whole {
            return if chosen.seq > present.seq {
                Ok(Some(present.seq))
            } else {
                Err(VaultError::NothingToRecover)
            };
        }
        match Header::take(&mut Take::new(bytes)) {
            Ok(named) if named != chosen.header => {
                if named.installation == chosen.header.installation
                    && named.generation > chosen.header.generation
                {
                    Err(VaultError::EarlierRoot)
                } else if latch_is_ours {
                    Ok(None)
                } else {
                    Err(VaultError::NothingToRecover)
                }
            }
            _ => Ok(None),
        }
    }

    /// Before a change: what this vault holds is what stands on the disk. If a
    /// write that seemed to fail did arrive, the vault takes it over and the
    /// caller decides anew.
    fn look_again(&mut self, vault: &mut Vault) -> Result<(), VaultError> {
        let present = self.envelope()?;
        if present.bytes() == vault.envelope.bytes() {
            self.try_latch(vault);
            return Ok(());
        }
        if present.header != *vault.header() || !present.mac_fits(&vault.root) {
            return Err(Recovery::EnvelopeDamaged.into());
        }
        if present.seq <= vault.seq() {
            return Err(Recovery::EnvelopeOlder.into());
        }
        vault.envelope = present;
        // What was not written yet was decided over an earlier policy. Its wish
        // is not noted on the disk, so it is judged again.
        vault.unwritten = None;
        vault.latch_due = true;
        self.try_latch(vault);
        Err(VaultError::MovedOn)
    }

    fn add(
        &mut self,
        vault: &mut Vault,
        head: SlotHead,
        descriptor: Vec<u8>,
        way: &WayIn,
        again: Again,
    ) -> Result<SlotId, VaultError> {
        self.look_again(vault)?;
        check_again(vault, &again)?;
        if vault.opens_with(way.secret()) {
            return Err(VaultError::KeyInUse);
        }
        let of_kind = |kind| vault.envelope.of_kind(kind).count();
        let kinds = [Kind::Entry, Kind::Hardware, Kind::Recovery];
        if of_kind(head.kind) > 0 && kinds.into_iter().any(|kind| of_kind(kind) > 1) {
            return Err(VaultError::ChangeUnderWay);
        }
        let slot = Slot::wrap(
            vault.header(),
            head,
            descriptor,
            way.secret(),
            &vault.root,
            &mut self.random,
        )?;
        // The older of two of one kind stands first.
        let mut slots = vault.envelope.slots.clone();
        let at = slots.partition_point(|other| other.head.kind <= head.kind);
        slots.insert(at, slot);
        let next = vault.next(&slots, vault.policy())?;
        self.change(vault, next, &[(head.id, way)])?;
        Ok(head.id)
    }

    fn drop_slot(&mut self, vault: &mut Vault, slot: SlotId) -> Result<(), VaultError> {
        let mut slots = vault.envelope.slots.clone();
        slots.retain(|other| other.head.id != slot);
        let next = vault.next(&slots, vault.policy())?;
        self.change(vault, next, &[])
    }

    fn change_policy(&mut self, vault: &mut Vault, policy: &Policy) -> Result<(), VaultError> {
        let next = vault.next(&vault.envelope.slots, policy)?;
        self.change(vault, next, &[])
    }

    /// Writes the next envelope of an open vault, then the latch. Once the
    /// envelope stands the change is made: a latch that fails is due, and
    /// tried again.
    fn change(
        &mut self,
        vault: &mut Vault,
        next: Envelope,
        fresh: &[(SlotId, &WayIn)],
    ) -> Result<(), VaultError> {
        self.write_envelope(&next, &vault.root, fresh, true)?;
        vault.envelope = next;
        vault.unwritten = None;
        vault.latch_due = true;
        self.try_latch(vault);
        Ok(())
    }

    /// Writes a root's first envelope and its latch. Here the latch has to
    /// arrive, for without it a lost envelope would not be noticed.
    fn write_root(&mut self, new: NewRoot) -> Result<Unlocked, VaultError> {
        let NewRoot {
            mut vault,
            entry,
            recovery,
        } = new;
        let slot = |kind| {
            let mut slots = vault.envelope.of_kind(kind);
            slots.next().map(|slot| slot.head.id).ok_or(Bounds)
        };
        let fresh = [
            (slot(Kind::Entry)?, &WayIn::Entry(entry)),
            (slot(Kind::Recovery)?, &WayIn::Recovery(recovery)),
        ];
        self.write_envelope(&vault.envelope, &vault.root, &fresh, true)?;
        self.write_latch(&mut vault, true)?;
        Ok(unlocked(vault, LatchFound::Fitting))
    }

    pub(crate) fn write_envelope(
        &self,
        next: &Envelope,
        root: &Secret,
        fresh: &[(SlotId, &WayIn)],
        keep: bool,
    ) -> Result<(), VaultError> {
        put(&self.envelopes, &ENVELOPE, next.bytes(), keep, |bytes| {
            Envelope::parse(bytes, self.platform).is_ok_and(|written| {
                written.mac_fits(root)
                    && fresh.iter().all(|(id, way)| {
                        written
                            .unwrap(way)
                            .is_some_and(|(slot, _, opened)| slot == *id && opened.same(root))
                    })
            })
        })
    }

    fn write_latch(&self, vault: &mut Vault, keep: bool) -> Result<(), VaultError> {
        let (root, header, seq) = (&vault.root, vault.header(), vault.seq());
        let bytes = Latch::make(root, header, seq)?;
        put(&self.latches, &LATCH, &bytes, keep, |bytes| {
            Latch::read(bytes, root, header).is_ok_and(|latch| latch.proven_seq() == Some(seq))
        })?;
        vault.latch_due = false;
        Ok(())
    }

    fn mend_latch(&mut self, vault: &mut Vault) -> Result<(), VaultError> {
        if vault.latch_due {
            self.write_latch(vault, true)?;
        }
        Ok(())
    }

    /// A latch that cannot be written now does not stop an unlock or a change
    /// (paragraph 49): it stays due, and the vault says so.
    fn try_latch(&mut self, vault: &mut Vault) {
        let _ = self.mend_latch(vault);
    }
}

fn unlocked(vault: Vault, latch: LatchFound) -> Unlocked {
    let presence = Presence {
        root: vault.header().root,
    };
    Unlocked {
        vault,
        presence,
        latch,
    }
}

fn check_again(vault: &Vault, again: &Again) -> Result<(), VaultError> {
    if again.root == vault.header().root && vault.has(again.slot, again.kind) {
        Ok(())
    } else {
        Err(VaultError::KeyNeeded)
    }
}

/// Refuses an envelope whose root is before the one the latch names, and an
/// envelope from outside that belongs to another device.
fn same_or_later(chosen: &Header, latch: &Header, source: Source) -> Result<(), VaultError> {
    if chosen.installation != latch.installation {
        return match source {
            Source::Present => Ok(()),
            Source::Previous | Source::Given(_) => Err(VaultError::OtherDevice),
        };
    }
    if chosen.generation < latch.generation {
        Err(VaultError::EarlierRoot)
    } else {
        Ok(())
    }
}

/// Paragraph 21, for either file. What was begun and did not arrive is removed
/// again; if that fails too, the next write does it.
fn put<F: Folder>(
    folder: &F,
    place: &Place,
    bytes: &[u8],
    keep: bool,
    opens: impl FnOnce(&[u8]) -> bool,
) -> Result<(), VaultError> {
    let beside = [place.present, place.previous].map(|name| format!("{name}{UNFINISHED}"));
    if let Err(error) = replace(folder, place, &beside, bytes, keep, opens) {
        for name in &beside {
            let _ = folder.remove(name);
        }
        return Err(error.into());
    }
    Ok(folder.sync_folder()?)
}

/// The steps up to the rename. Until then the present file stands untouched.
fn replace<F: Folder>(
    folder: &F,
    place: &Place,
    [beside, beside_previous]: &[String; 2],
    bytes: &[u8],
    keep: bool,
    opens: impl FnOnce(&[u8]) -> bool,
) -> io::Result<()> {
    folder.remove(beside_previous)?;
    write_beside(folder, beside, bytes)?;
    let back = folder.read(beside, place.most + 1)?;
    if !back.is_some_and(|back| back == bytes && opens(&back)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "what was written does not read back",
        ));
    }
    if keep {
        if let Some(present) = folder.read(place.present, place.most + 1)? {
            write_beside(folder, beside_previous, &present)?;
            folder.rename(beside_previous, place.previous)?;
        }
    }
    folder.rename(beside, place.present)
}
