//! The local policy and the rule that decides what a wish from outside may do
//! to it (paragraphs 17 to 19 and 43 to 47).
//!
//! A wish comes out of a drive that others can write to, so any wish is taken
//! as hostile: it can make a limit tighter or lock once, and nothing else.

use crate::bytes::{self, Take};
use crate::error::{Bounds, FormatError};

const IDLE_S: std::ops::RangeInclusive<u32> = 60..=3_600;
const HARD_S: std::ops::RangeInclusive<u32> = 3_600..=604_800;
/// How far the clock of the device that asked for a lock may run ahead.
const CLOCKS_DIFFER_MS: u64 = 300_000;
/// How far the revision of a wish may run ahead of the last one. Who writes a
/// wish takes the revision the device last reported, plus one.
const MOST_STEPS: u64 = 1_000_000;
const NS_PER_S: u64 = 1_000_000_000;

/// A moment by the clock on the wall, UTC in milliseconds: when somebody asked
/// for a lock, and when a person last unlocked as others see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct UtcMs(pub u64);

/// A moment on the clock that runs since the boot and counts sleep, in
/// nanoseconds. The long limit and the grant run on it, never on UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct BootNs(pub u64);

/// A pairing with a server. Not a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EnrolmentId(pub [u8; 16]);

/// The two limits, in seconds: without input at the computer, and since a
/// person last unlocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub idle_s: u32,
    pub hard_s: u32,
}

impl Limits {
    /// What a new installation begins with: 15 minutes and 72 hours.
    pub const FIRST: Self = Self {
        idle_s: 900,
        hard_s: 259_200,
    };

    pub(crate) fn in_bounds(self) -> bool {
        IDLE_S.contains(&self.idle_s) && HARD_S.contains(&self.hard_s)
    }

    /// The shorter one of each.
    fn tighter(self, other: Self) -> Self {
        Self {
            idle_s: self.idle_s.min(other.idle_s),
            hard_s: self.hard_s.min(other.hard_s),
        }
    }

    /// Whether some limit is longer than in `other`.
    pub(crate) fn looser_than(self, other: Self) -> bool {
        self.idle_s > other.idle_s || self.hard_s > other.hard_s
    }
}

/// The policy as the envelope holds it. Only this crate makes one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub(crate) rev: u64,
    pub(crate) limits: Limits,
    pub(crate) wish: u64,
    pub(crate) lock_seen_ms: u64,
    pub(crate) enrolment: [u8; 16],
    pub(crate) cut: u64,
}

impl Policy {
    pub(crate) const LEN: usize = 56;

    pub(crate) const FIRST: Self = Self {
        rev: 1,
        limits: Limits::FIRST,
        wish: 0,
        lock_seen_ms: 0,
        enrolment: [0; 16],
        cut: 0,
    };

    /// Counts the changes of the policy from 1.
    pub fn rev(&self) -> u64 {
        self.rev
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// The revision of the last valid wish; 0 when there was none.
    pub fn wish(&self) -> u64 {
        self.wish
    }

    /// The latest lock request seen.
    pub fn lock_seen_ms(&self) -> UtcMs {
        UtcMs(self.lock_seen_ms)
    }

    /// The pairing with a server, if there is one.
    pub fn enrolment(&self) -> Option<EnrolmentId> {
        (self.enrolment != [0; 16]).then_some(EnrolmentId(self.enrolment))
    }

    /// The number of the cut-off that ended this pairing, if one did.
    pub fn cut(&self) -> Option<u64> {
        (self.cut != 0).then_some(self.cut)
    }

    /// When everything locks. `None`, when the moment cannot be told, means
    /// now.
    pub fn deadline(&self, last_unlock: BootNs) -> Option<BootNs> {
        let limit_ns = u64::from(self.limits.hard_s).checked_mul(NS_PER_S)?;
        last_unlock.0.checked_add(limit_ns).map(BootNs)
    }

    /// Whether the long limit has passed. A clock that went back counts as
    /// passed.
    pub fn is_over(&self, last_unlock: BootNs, now: BootNs) -> bool {
        now < last_unlock
            || self
                .deadline(last_unlock)
                .is_none_or(|deadline| now >= deadline)
    }

    pub(crate) fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        out.extend_from_slice(&self.rev.to_be_bytes());
        out.extend_from_slice(&self.limits.idle_s.to_be_bytes());
        out.extend_from_slice(&self.limits.hard_s.to_be_bytes());
        out.extend_from_slice(&self.wish.to_be_bytes());
        out.extend_from_slice(&self.lock_seen_ms.to_be_bytes());
        out.extend_from_slice(&self.enrolment);
        out.extend_from_slice(&self.cut.to_be_bytes());
        out
    }

    pub(crate) fn parse(bytes: &[u8]) -> Result<Self, FormatError> {
        let mut take = Take::new(bytes);
        let policy = Self {
            rev: take.counter()?,
            limits: Limits {
                idle_s: take.u32()?,
                hard_s: take.u32()?,
            },
            wish: take.u64()?,
            lock_seen_ms: take.u64()?,
            enrolment: take.array()?,
            cut: take.u64()?,
        };
        take.end()?;
        let paired = policy.enrolment != [0; 16];
        if policy.limits.in_bounds() && (paired || policy.cut == 0) {
            Ok(policy)
        } else {
            Err(FormatError::Malformed)
        }
    }

    /// What of this policy, which could not be written yet, is still owed when
    /// an envelope with `arrived` turns out to stand on the disk. `None` when
    /// all of it arrived.
    ///
    /// `arrived` may be any earlier try, also one that this policy was not
    /// built on. Only locks, cut-offs and tighter limits are ever owed, so each
    /// field takes the stricter or later value, and nothing that was decided
    /// gets lost.
    pub(crate) fn still_owed_after(&self, arrived: &Self) -> Option<Self> {
        let Ok(next) = arrived.raised() else {
            return Some(*self);
        };
        let mut owed = Self {
            rev: next.rev.max(self.rev),
            limits: self.limits.tighter(arrived.limits),
            wish: self.wish.max(arrived.wish),
            lock_seen_ms: self.lock_seen_ms.max(arrived.lock_seen_ms),
            ..next
        };
        // A cut-off is of one pairing and says nothing of a later one.
        if self.enrolment == arrived.enrolment {
            owed.cut = self.cut.max(arrived.cut);
        }
        let same = Self {
            rev: arrived.rev,
            ..owed
        };
        (same != *arrived).then_some(owed)
    }

    /// The same policy with its revision raised, to be changed further.
    pub(crate) fn raised(&self) -> Result<Self, Bounds> {
        Ok(Self {
            rev: bytes::raised(self.rev)?,
            ..*self
        })
    }
}

/// What somebody asked for from outside, already read into its types. What the
/// reader cannot read whole is no wish at all: it passes `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Wish {
    pub rev: u64,
    pub idle_s: Option<u32>,
    pub hard_s: Option<u32>,
    /// Lock, if the last unlock was before this moment.
    pub lock_ms: Option<UtcMs>,
}

impl Wish {
    /// Whether this is the next wish after `last`: newer, and not so far ahead
    /// that no honest wish could follow it (paragraph 67).
    fn follows(&self, last: u64) -> bool {
        self.rev
            .checked_sub(last)
            .is_some_and(|steps| (1..=MOST_STEPS).contains(&steps))
    }

    fn in_bounds(&self) -> bool {
        self.idle_s.is_none_or(|idle| IDLE_S.contains(&idle))
            && self.hard_s.is_none_or(|hard| HARD_S.contains(&hard))
    }
}

/// The moments a wish is judged at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    pub now_ms: UtcMs,
    pub last_unlock_ms: UtcMs,
}

/// What [`judge`] decided. Give it to [`crate::Protection::note`] first, and
/// then do what [`crate::Noted`] says.
///
/// "First" is the order, not a condition: a lock that cannot be noted, on a
/// full disk for example, is carried out all the same (paragraph 70).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    pub(crate) judged: Policy,
    pub(crate) next: Option<Policy>,
    locks: bool,
    question: Option<Question>,
}

impl Verdict {
    /// The policy after this wish; `None` when nothing changes.
    pub fn next(&self) -> Option<&Policy> {
        self.next.as_ref()
    }

    /// Whether everything locks now, once. It holds whether the verdict can be
    /// written or not.
    pub fn locks(&self) -> bool {
        self.locks
    }

    /// What only a person at this device may allow.
    pub fn question(&self) -> Option<Question> {
        self.question
    }
}

/// A limit that somebody wants longer. It waits for a person at this device,
/// bound to one revision of the policy and to one wish. An answer, a change of
/// the policy or a new valid wish ends it; a wish that is deleted or invalid
/// leaves it standing (paragraph 65).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Question {
    policy_rev: u64,
    wish_rev: u64,
    from: Limits,
    to: Limits,
}

impl Question {
    /// The limits in force while the question waits.
    pub fn from(&self) -> Limits {
        self.from
    }

    /// The limits after a yes. A limit that is not asked about is unchanged.
    pub fn to(&self) -> Limits {
        self.to
    }

    /// Whether the question still waits under this policy. A new valid wish is
    /// noted in the policy, so it shows here too.
    pub fn stands(&self, policy: &Policy) -> bool {
        self.policy_rev == policy.rev && self.wish_rev == policy.wish && self.from == policy.limits
    }
}

/// What a wish may do. A pure function: the same policy, wish and times always
/// give the same verdict.
///
/// - A bad, deleted, older or repeated wish changes nothing, and neither does
///   one whose revision is so far ahead that no honest wish could follow.
/// - A tighter limit acts at once, a looser one becomes a question.
/// - A lock acts once, and never from further ahead than two clocks differ.
///
/// An open question lives in memory only. After a restart the stricter value
/// stands, and whoever wants another asks anew (paragraph 69).
pub fn judge(policy: &Policy, wish: Option<&Wish>, times: Times) -> Verdict {
    let nothing = Verdict {
        judged: *policy,
        next: None,
        locks: false,
        question: None,
    };
    let Some(wish) = wish.filter(|wish| wish.follows(policy.wish) && wish.in_bounds()) else {
        return nothing;
    };
    let Ok(mut next) = policy.raised() else {
        return nothing;
    };
    next.wish = wish.rev;

    let now = policy.limits;
    let wanted = Limits {
        idle_s: wish.idle_s.unwrap_or(now.idle_s),
        hard_s: wish.hard_s.unwrap_or(now.hard_s),
    };
    next.limits = wanted.tighter(now);
    let to = Limits {
        idle_s: wanted.idle_s.max(next.limits.idle_s),
        hard_s: wanted.hard_s.max(next.limits.hard_s),
    };

    let mut locks = false;
    let latest = times.now_ms.0.saturating_add(CLOCKS_DIFFER_MS);
    // A request from further ahead does not act and is not noted either: it
    // would swallow every honest lock until then. Its wish is spent, so it does
    // not act later (paragraph 68).
    if let Some(UtcMs(at)) = wish.lock_ms.filter(|at| at.0 <= latest) {
        locks = at > times.last_unlock_ms.0 && at > policy.lock_seen_ms;
        next.lock_seen_ms = policy.lock_seen_ms.max(at);
    }

    Verdict {
        judged: *policy,
        next: Some(next),
        locks,
        question: to.looser_than(next.limits).then_some(Question {
            policy_rev: next.rev,
            wish_rev: wish.rev,
            from: next.limits,
            to,
        }),
    }
}
