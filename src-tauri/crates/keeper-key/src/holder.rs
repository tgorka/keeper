//! What the keeper of the key decides (AD-12, AD-15). Nothing here reads a
//! clock, a line or a session: the moments and the events are given in.
//!
//! ```text
//! locked ── a person's key ──▶ open ──▶ closing ──▶ shutting ──▶ locked
//!                               ▲          │
//!                               └── undone ┘
//! ```
//!
//! *Closing* can be undone: keeperd saves what was typed and ends what is under
//! way. It says now and then that it is still at work, for nobody waits for a
//! silent one. *Shutting* cannot be undone: keeperd closes its stores, the
//! closed folder goes (story 2.2), and the key is wiped last.

use keeper_vault::{BootNs, KeyName, RootInHand, SingleKey, Vault};

const SECOND: u64 = 1_000_000_000;
/// How long before the long limit closing begins, and the most it takes after
/// any other reason, while keeperd says that it is at work.
const CLOSING: u64 = 600 * SECOND;
/// How long keeperd may be silent in a closing that somebody asked for.
const SILENT: u64 = 60 * SECOND;
/// The most that is left for saving when the long limit has passed unseen, in
/// sleep for example.
const LATE: u64 = 60 * SECOND;
/// The most that keeperd has to close its stores: longer than its own stop may
/// take (`TimeoutStopSec=45`).
const SHUTTING: u64 = 60 * SECOND;
/// The same when the holder itself is told to end; its unit gives it 45 s.
const STOPPING: u64 = 30 * SECOND;

/// Why everything locks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The long limit since a person last unlocked.
    Deadline,
    ByHand,
    /// This device was cut off.
    CutOff,
    /// The login session ended.
    Logout,
    /// The closed folder died unexpectedly while open (AD-5).
    FolderLost,
    /// The holder itself was told to end.
    Stopped,
}

impl Reason {
    /// Stronger reasons win when two closings meet.
    fn weight(self) -> u8 {
        match self {
            Self::Deadline => 0,
            Self::ByHand => 1,
            Self::Logout => 2,
            Self::CutOff => 3,
            Self::FolderLost => 4,
            Self::Stopped => 5,
        }
    }
}

/// What stands, for whoever listens. Never "locked" before the key is wiped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// There is no key.
    Locked,
    /// Everything locks at `deadline`, unless a person unlocks before.
    Open { deadline: BootNs },
    /// Closing, at the latest until `until`, and no longer than a minute after
    /// keeperd's last word that it is at work. A person's unlock ends it.
    Closing { reason: Reason, until: BootNs },
    /// An unlock waits for its end.
    Shutting { reason: Reason },
}

/// Why something was not done. It says nothing of any key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("keeper is locked")]
    Locked,
    #[error("keeper is shutting; try again when it is locked")]
    Shutting,
    #[error("this moment needs the key of the password entry or the recovery key")]
    NeedsKey,
    #[error("this key opens nothing here")]
    KeyRefused,
    #[error("the envelope or the latch cannot be opened as they stand")]
    Envelope,
    #[error("there is no login session to bind the key to")]
    NoSession,
    #[error("this was not understood, or is not for who asked")]
    NotUnderstood,
    #[error("the bare closed folder holds unexpected files; refusing to mount over it")]
    BareFolderNotEmpty,
    #[error("the bare closed folder is missing its sentinel or is damaged")]
    BareFolderDamaged,
    #[error("the closed folder is older than the data directory")]
    FolderOlder,
    #[error("the data directory is older than the closed folder")]
    DirectoryOlder,
    #[error("the data directory and closed folder do not belong to the same pair")]
    OtherPair,
    #[error("a half of the pair is missing, unreadable, or damaged")]
    PairDamaged,
    #[error("gocryptfs 2.7.0 or newer is required")]
    GocryptfsTooOld,
    #[error("the closed folder could not be opened or flushed")]
    FolderMount,
}

/// The holder of the key.
pub struct Holder {
    held: Option<Held>,
    /// Whether keeperd is on the line. Without it nobody saves anything and no
    /// store is open, so nothing is waited for.
    heard: bool,
}

struct Held {
    vault: Vault,
    last_unlock: BootNs,
    stage: Stage,
    /// Whether any `keeperd` line attached during this unlock session.
    keeperd_attached: bool,
    /// Whether `keeperd` confirmed `Ask::Closed` during `Shutting`.
    keeperd_closed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Open,
    Closing {
        reason: Reason,
        /// The end, whatever keeperd says.
        until: BootNs,
        /// The end unless keeperd says before that it is at work. Ahead of the
        /// long limit nobody has to say so.
        silent: BootNs,
    },
    Shutting {
        reason: Reason,
        until: BootNs,
        /// keeperd's stores are closed, or nobody is left who has one open.
        closed: bool,
    },
}

fn after(now: BootNs, ns: u64) -> BootNs {
    BootNs(now.0.saturating_add(ns))
}

impl Held {
    /// When everything locks. A moment that cannot be told is now.
    fn deadline(&self, now: BootNs) -> BootNs {
        let deadline = self.vault.policy().deadline(self.last_unlock);
        deadline.filter(|_| now >= self.last_unlock).unwrap_or(now)
    }

    /// The next stage, if it has come.
    fn next(&self, now: BootNs, heard: bool) -> Option<Stage> {
        let deadline = self.deadline(now);
        match self.stage {
            Stage::Open if now >= deadline => {
                Some(closing(Reason::Deadline, after(now, LATE), now))
            }
            Stage::Open if after(now, CLOSING) >= deadline => {
                Some(closing(Reason::Deadline, deadline, now))
            }
            Stage::Closing {
                reason,
                until,
                silent,
            } => {
                let waits = heard && now < silent || self.is_early(reason, now);
                (now >= until || !waits).then(|| shutting(reason, now))
            }
            Stage::Shutting {
                reason,
                until,
                closed: false,
            } if now >= until || !heard => Some(Stage::Shutting {
                reason,
                until,
                closed: true,
            }),
            _ => None,
        }
    }

    /// Closing ahead of the long limit: it runs until then, whoever is ready.
    fn is_early(&self, reason: Reason, now: BootNs) -> bool {
        reason == Reason::Deadline && now < self.deadline(now)
    }

    fn unlocked(&mut self, now: BootNs) {
        self.last_unlock = now;
        self.stage = Stage::Open;
    }
}

fn closing(reason: Reason, until: BootNs, now: BootNs) -> Stage {
    Stage::Closing {
        reason,
        until,
        silent: after(now, SILENT),
    }
}

fn shutting(reason: Reason, now: BootNs) -> Stage {
    let most = match reason {
        Reason::Stopped => STOPPING,
        _ => SHUTTING,
    };
    Stage::Shutting {
        reason,
        until: after(now, most),
        closed: false,
    }
}

impl Default for Holder {
    fn default() -> Self {
        Self::new()
    }
}

impl Holder {
    /// Without a key: how it starts, always.
    pub fn new() -> Self {
        Self {
            held: None,
            heard: false,
        }
    }

    pub fn state(&self, now: BootNs) -> State {
        match &self.held {
            None => State::Locked,
            Some(held) => match held.stage {
                Stage::Open => State::Open {
                    deadline: held.deadline(now),
                },
                Stage::Closing { reason, until, .. } => State::Closing { reason, until },
                Stage::Shutting { reason, .. } => State::Shutting { reason },
            },
        }
    }

    pub fn holds_key(&self) -> bool {
        self.held.is_some()
    }

    pub(crate) fn vault(&self) -> Option<&Vault> {
        self.held.as_ref().map(|held| &held.vault)
    }

    /// Whether stores closed cleanly during this unlock session (either no
    /// `keeperd` attached or `keeperd` confirmed `Ask::Closed` during shutting).
    pub(crate) fn closed_cleanly(&self) -> bool {
        self.held
            .as_ref()
            .is_some_and(|held| !held.keeperd_attached || held.keeperd_closed)
    }

    /// Takes every step whose moment has come. It comes before each of the
    /// others: after a sleep the timer may be the last to be heard.
    pub fn look(&mut self, now: BootNs) {
        let heard = self.heard;
        if let Some(held) = &mut self.held {
            while let Some(next) = held.next(now, heard) {
                held.stage = next;
            }
        }
    }

    /// When to look again. `None` while there is nothing to wait for.
    pub fn wake_at(&self, now: BootNs) -> Option<BootNs> {
        let held = self.held.as_ref()?;
        match held.stage {
            Stage::Open => Some(BootNs(held.deadline(now).0.saturating_sub(CLOSING))),
            Stage::Closing { reason, until, .. } if held.is_early(reason, now) => Some(until),
            Stage::Closing { until, silent, .. } => Some(until.min(silent)),
            Stage::Shutting { closed: true, .. } => None,
            Stage::Shutting { until, .. } => Some(until),
        }
    }

    /// keeperd is on the line, or is not. Its coming and going moves no moment.
    pub fn hears(&mut self, heard: bool, now: BootNs) {
        self.heard = heard;
        if heard {
            if let Some(held) = &mut self.held {
                held.keeperd_attached = true;
            }
        }
        self.look(now);
    }

    /// A person's key opened `vault`, and there was none before.
    pub fn opened(&mut self, vault: Vault, now: BootNs) {
        self.held = Some(Held {
            vault,
            last_unlock: now,
            stage: Stage::Open,
            keeperd_attached: self.heard,
            keeperd_closed: false,
        });
        self.look(now);
    }

    /// A person gave a key again: that ends every closing and moves the long
    /// limit. The root they opened has to be the one that is held.
    pub fn given_again(&mut self, root: &RootInHand, now: BootNs) -> Result<(), Refusal> {
        self.look(now);
        let held = self.held.as_mut().ok_or(Refusal::Locked)?;
        if matches!(
            held.stage,
            Stage::Shutting { .. }
                | Stage::Closing {
                    reason: Reason::FolderLost,
                    ..
                }
        ) {
            return Err(Refusal::Shutting);
        }
        if !held.vault.holds(root) {
            return Err(Refusal::KeyRefused);
        }
        held.unlocked(now);
        Ok(())
    }

    /// A person answered the system's question for the window. It moves the long
    /// limit, but it is no key: it opens nothing, and it undoes a closing only
    /// ahead of that limit, not after a lock by hand, a cut-off or a logout.
    pub fn answered(&mut self, now: BootNs) -> Result<(), Refusal> {
        self.look(now);
        let held = self.held.as_mut().ok_or(Refusal::Locked)?;
        match held.stage {
            Stage::Open => {}
            Stage::Closing { reason, .. } if held.is_early(reason, now) => {}
            Stage::Closing { .. } => return Err(Refusal::NeedsKey),
            Stage::Shutting { .. } => return Err(Refusal::Shutting),
        }
        held.unlocked(now);
        Ok(())
    }

    /// Locks everything for `reason`. A closing under way does not get longer
    /// by it, and from then on only a person's key undoes it.
    pub fn lock(&mut self, reason: Reason, now: BootNs) {
        self.look(now);
        if let Some(held) = &mut self.held {
            let until = after(now, CLOSING);
            held.stage = match held.stage {
                stage @ Stage::Shutting { .. } => stage,
                Stage::Open => closing(reason, until, now),
                Stage::Closing {
                    reason: before_reason,
                    until: before,
                    silent,
                } => {
                    let early = held.is_early(before_reason, now);
                    let chosen = if early || reason.weight() > before_reason.weight() {
                        reason
                    } else {
                        before_reason
                    };
                    Stage::Closing {
                        reason: chosen,
                        until: before.min(until),
                        silent: if early {
                            after(now, SILENT)
                        } else {
                            silent.min(after(now, SILENT))
                        },
                    }
                }
            };
        }
        self.look(now);
    }

    /// The holder itself has to end, and soon: nothing is asked any more.
    pub fn stop(&mut self, now: BootNs) {
        self.look(now);
        if let Some(held) = &mut self.held {
            match &mut held.stage {
                Stage::Shutting { until, .. } => *until = (*until).min(after(now, STOPPING)),
                stage => *stage = shutting(Reason::Stopped, now),
            }
        }
        self.look(now);
    }

    /// keeperd is still saving or ending something. Said in a closing, it is
    /// waited for a little longer, and never past the closing's own end.
    pub fn at_work(&mut self, now: BootNs) {
        self.look(now);
        if let Some(held) = &mut self.held {
            if let Stage::Closing { silent, .. } = &mut held.stage {
                *silent = after(now, SILENT);
            }
        }
    }

    /// keeperd saved what was typed and has nothing under way. Ahead of the
    /// long limit that ends nothing: until then a person may come back.
    pub fn settled(&mut self, now: BootNs) {
        self.look(now);
        if let Some(held) = &mut self.held {
            if let Stage::Closing { reason, .. } = held.stage {
                if !held.is_early(reason, now) {
                    held.stage = shutting(reason, now);
                }
            }
        }
        self.look(now);
    }

    /// keeperd's stores are closed. Said at any other time it means nothing.
    pub fn closed(&mut self, now: BootNs) {
        self.look(now);
        if let Some(held) = &mut self.held {
            if let Stage::Shutting { closed, .. } = &mut held.stage {
                *closed = true;
                held.keeperd_closed = true;
            }
        }
    }

    /// Everything that had to close before the key is closed. The closed folder
    /// goes now (story 2.2), and then [`Self::wipe`] follows.
    pub fn may_wipe(&self) -> Option<Reason> {
        match self.held.as_ref()?.stage {
            Stage::Shutting {
                reason,
                closed: true,
                ..
            } => Some(reason),
            _ => None,
        }
    }

    /// The last step of a full lock.
    pub fn wipe(&mut self) {
        self.held = None;
    }

    /// One key below the root, for keeperd.
    pub fn key(&mut self, name: &KeyName, now: BootNs) -> Result<SingleKey, Refusal> {
        self.look(now);
        let held = self.held.as_ref().ok_or(Refusal::Locked)?;
        if matches!(held.stage, Stage::Shutting { .. }) {
            return Err(Refusal::Shutting);
        }
        held.vault.single(name).map_err(|_| Refusal::NotUnderstood)
    }
}
