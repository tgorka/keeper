//! What the dispatcher asks of the binary that composes it when a caller is
//! on the wire (story 123.4; MA/AD-5): the policy of this call, the domains
//! this device holds, whether one may be listed now, the replica's facts for
//! a gate, the clock, and the device-local record of wire-made proposals.
//!
//! The rule itself is `keeper-runtime`'s; a host answers questions and never
//! decides what a caller may do.

use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

use crate::{Door, Facts, OpError};

/// How a write through the wire is treated (`wire.writes`, MA/OQ-1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WriteMode {
    /// No write lands (the default).
    Refuse,
    /// A write becomes a proposal the person decides in keeper's window.
    Propose,
    /// A write runs as sent, as the person's own.
    Apply,
}

impl WriteMode {
    /// The stored spellings, in the settings key's order.
    pub const ALL: [WriteMode; 3] = [WriteMode::Refuse, WriteMode::Propose, WriteMode::Apply];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Refuse => "refuse",
            Self::Propose => "propose",
            Self::Apply => "apply",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == value)
    }
}

/// Which process listens: keeper's app, which can decide a proposal in its
/// window, `keeperd`, keeper's background service, which answers as the app
/// does (KD/AD-3), or `keeper-cli serve`, which holds no `propose` mode
/// (DR-5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Listener {
    App,
    Serve,
    /// `keeperd` (KD/AD-3, story E02 S2): the app's column of every rule; the
    /// person decides its proposals in keeper's window.
    Daemon,
}

/// A `(server, domain)` pair (SR-7): never a bare domain name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DomainRef {
    pub server: String,
    pub domain: String,
}

impl DomainRef {
    #[must_use]
    pub fn new(server: impl Into<String>, domain: impl Into<String>) -> Self {
        Self {
            server: server.into(),
            domain: domain.into(),
        }
    }
}

/// What a call addresses, where something in it may be marked private.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Addressed {
    Domain(DomainRef),
    /// A notes vault, by its id: the notes of one drive's folder.
    Vault(String),
}

/// The policy of one wire call (MA/AD-5 step 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WirePolicy {
    pub listener: Listener,
    /// The reach list: the person's own domains, as they listed them.
    pub domains: Vec<DomainRef>,
    /// The group domains the person listed (`wire.group_domains`, D-52):
    /// reached for reading alone, whatever `writes` says.
    pub group_domains: Vec<DomainRef>,
    pub writes: WriteMode,
    /// `wire.surfaces` (A2UI/AD-8): whether a `present` call through a door
    /// may draw, change or remove an agent surface on this device. Read as
    /// `true` only from exactly `on`, and only on [`Listener::App`] or
    /// [`Listener::Daemon`]: nothing renders a surface where `keeper-cli
    /// serve` listens. It never makes a
    /// proposal and never reads `writes`.
    pub surfaces: bool,
    /// `wire.web` (KD/AD-6): whether the browser door ([`crate::Door::Web`])
    /// answers at all. Read as `true` only from exactly `on`, and only on
    /// [`Listener::App`] or [`Listener::Daemon`]: `keeper-cli serve` has no
    /// browser door. Session state, never reachable over the wire (INV-6).
    pub web: bool,
}

impl WirePolicy {
    /// Nothing listed, every write refused, no surface drawn, the browser
    /// door shut.
    #[must_use]
    pub fn closed(listener: Listener) -> Self {
        Self {
            listener,
            domains: Vec::new(),
            group_domains: Vec::new(),
            writes: WriteMode::Refuse,
            surfaces: false,
            web: false,
        }
    }

    /// Every pair the person listed, their own and their groups'.
    #[must_use]
    pub fn listed(&self) -> Vec<DomainRef> {
        let mut listed = self.domains.clone();
        for domain in &self.group_domains {
            if !listed.contains(domain) {
                listed.push(domain.clone());
            }
        }
        listed
    }
}

/// How Settings offers a domain this device holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    /// It is listed with the group domains (`wire.group_domains`), else with
    /// the person's own (`wire.domains`).
    pub group: bool,
    /// Why it may not be listed there now, in a sentence.
    pub reason: Option<String>,
}

/// What the device-local record counts as still open (DR-11).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenProposals {
    pub count: usize,
    /// The sum of the open proposals' change sizes, in bytes.
    pub bytes: u64,
}

/// A proposal the dispatcher made for a wire caller, as its handler answered
/// it: the host records it, or says why the answer is a refusal.
#[derive(Debug)]
pub struct ProposalMade<'a> {
    /// The operation the caller sent (`graph.apply` or `graph.propose`).
    pub requested: &'a str,
    /// The proposal operation that ran.
    pub operation: &'a str,
    pub domain: &'a DomainRef,
    pub door: Door,
    pub at_ms: u64,
    pub expires_at_ms: Option<u64>,
    /// The size of the change, in bytes of its JSON.
    pub change_bytes: u64,
    /// A gate made it a proposal under `apply` (a `Guidance` or `Vocabulary`
    /// change, or an id the replica does not know).
    pub gated: bool,
    /// The handler's answer.
    pub answer: &'a serde_json::Value,
}

/// What was marked private in a place at one moment, in the host's own form.
#[derive(Clone)]
pub struct Settled {
    pub what: Arc<dyn Any + Send + Sync>,
    /// Whether anything was refused since `was` for the place not being whole:
    /// an answer from in between may have taken that for something else.
    pub is_broken: bool,
}

impl Settled {
    #[must_use]
    pub fn of(what: impl Any + Send + Sync) -> Self {
        Self {
            what: Arc::new(what),
            is_broken: false,
        }
    }

    /// Of a place in which nothing can be marked, or that is not held.
    #[must_use]
    pub fn nothing() -> Self {
        Self::of(())
    }

    #[must_use]
    pub fn is_nothing(&self) -> bool {
        self.what.is::<()>()
    }
}

/// Why it cannot be told now what is marked private in a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsettled {
    /// More is known to come from the server than is here.
    Behind,
    /// Something is marked by now that was not when the question began.
    Moved,
}

/// The binary's side of the wire rule.
pub trait WireHost: Send + Sync {
    /// This call's policy, read now (step 1).
    fn policy(&self) -> WirePolicy;
    /// The domains this device holds, on servers it is paired with.
    fn held(&self) -> Vec<DomainRef>;
    /// Whether `domain` may be listed now (MA/OQ-3; A-9, m13): `Err` is the
    /// reason, in a sentence for Settings.
    fn eligible(&self, domain: &DomainRef) -> Result<(), String>;
    /// Whether `domain` is a group's that may be listed now (D-52): `Err` is
    /// the reason, in a sentence for Settings. A host that does not answer
    /// lists no group's domain.
    fn group_eligible(&self, _domain: &DomainRef) -> Result<(), String> {
        Err("this keeper lists no group's domain".to_owned())
    }
    /// How Settings offers `domain`. A listed group's domain that fails its
    /// rule stays with the groups, with why, unless it is now the person's
    /// own.
    fn standing(&self, domain: &DomainRef) -> Standing {
        let group = self.group_eligible(domain);
        let own = self.eligible(domain);
        let listed = own.is_err() && self.policy().group_domains.contains(domain);
        match group {
            Ok(()) => Standing {
                group: true,
                reason: None,
            },
            Err(reason) if listed => Standing {
                group: true,
                reason: Some(reason),
            },
            Err(_) => Standing {
                group: false,
                reason: own.err(),
            },
        }
    }
    /// What a gate may ask of `domain`'s replica.
    fn facts(&self, domain: &DomainRef) -> Box<dyn Facts + Send + '_>;
    /// Whether `input` names something of `place` that its owner marked private,
    /// or that could not be read to tell: by an id, a link or a path. With
    /// `changes` also whether something of that kind lies in a folder it names.
    /// May wait for a disk, and for the server to bring one text. Every host
    /// says so itself: no answer would be right for all of them.
    ///
    /// # Errors
    ///
    /// Why it cannot be told yet (for example more of the drive is still to come).
    fn names_private(
        &self,
        place: &Addressed,
        input: &serde_json::Value,
        changes: bool,
    ) -> Result<bool, Unsettled>;
    /// Wait for at most `patience` until this device holds all that the server has
    /// told it of `place`, and say what is marked private there then. With `was`,
    /// what stood there when the question began, it is an error too if anything is
    /// marked that was not marked at that time. A place that is not known to be
    /// whole is never said to be: whoever asks is refused, and not answered from
    /// what may be private by now. As [`WireHost::names_private`], a host says so
    /// itself.
    ///
    /// # Errors
    ///
    /// Why it cannot be told.
    fn settled(
        &self,
        place: &Addressed,
        was: Option<&Settled>,
        patience: Duration,
    ) -> Result<Settled, Unsettled>;
    /// `answer` without whatever in it says something of `place` that is marked
    /// private; `Ok(None)` when the answer itself is about that. As
    /// [`WireHost::names_private`], a host says so itself.
    ///
    /// # Errors
    ///
    /// Why it cannot be told yet (for example more of the drive is still to come).
    fn without_private(
        &self,
        place: &Addressed,
        answer: serde_json::Value,
    ) -> Result<Option<serde_json::Value>, Unsettled>;
    /// The device's person in `domain` (`Fixed::DeviceActor`).
    fn actor(&self, domain: &DomainRef) -> Option<String>;
    /// The dispatcher's clock, in Unix milliseconds (XR-9).
    fn now_ms(&self) -> u64;
    /// The wire-made proposals still open at `now_ms`.
    fn open_proposals(&self, now_ms: u64) -> OpenProposals;
    /// Record a proposal the wire made, or turn its answer into the wire's
    /// refusal (A-21 c).
    fn proposed(&self, made: &ProposalMade<'_>) -> Result<(), OpError>;
    /// The notes vaults a wire caller reaches now (`Scope::Vault`, story
    /// 123.8, DR-13): the ones the person ticked (`wire.vaults`) that this
    /// device holds, by id. A host that holds no vault reaches none.
    fn vaults(&self) -> Vec<String> {
        Vec::new()
    }
}
