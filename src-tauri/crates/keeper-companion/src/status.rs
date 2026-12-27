//! `companion.status` (CO/AD-4, `read`): on or off, found, version,
//! connected, history's state, and a reason in words — never a title, a
//! count or a project.
//!
//! Precedence: no server composed answers `unavailable`; else the switch
//! off answers `off`, having asked the server nothing; else what the server
//! says of itself, of keeper's credential, and what stops history. A switch
//! turned off while it is being answered is `off` too, and nothing more is
//! asked.

use keeper_companion_api::{CompanionReason, CompanionStatusVm, HistoryState, DRIVES_OPENING};
use keeper_ports::companion::{CompanionError, Consent, GrantState, ServerFacts};

use crate::{Companion, Fault};

/// The protocol version keeper reads (CO/AD-6).
pub const PROTOCOL: u32 = 2;

/// The reason a port error names in a status or an error.
#[must_use]
pub fn reason_of(error: &CompanionError) -> CompanionReason {
    match error {
        CompanionError::NoCli => CompanionReason::NoCli,
        CompanionError::NotRunning | CompanionError::Unreachable => CompanionReason::NotRunning,
        CompanionError::NotYours => CompanionReason::NotYours,
        CompanionError::WrongVersion(_) | CompanionError::Protocol => CompanionReason::WrongVersion,
        CompanionError::NotConnected
        | CompanionError::ThreadNotFound
        | CompanionError::LinkNotPaired
        | CompanionError::PeerUnreachable
        | CompanionError::LinkExpired
        | CompanionError::LinkRefused
        | CompanionError::LinkTooOld
        | CompanionError::Refused(_) => CompanionReason::NotConnected,
        CompanionError::Revoked => CompanionReason::Revoked,
    }
}

fn reason(fault: &Fault) -> CompanionReason {
    match fault {
        Fault::Unavailable(reason) => *reason,
        _ => CompanionReason::NotConnected,
    }
}

/// `companion.status`'s answer now.
pub async fn status(companion: &Companion) -> CompanionStatusVm {
    seen(companion).await.status
}

/// The status, and what it was read from.
pub(crate) struct Seen {
    pub status: CompanionStatusVm,
    /// The server found, when it speaks keeper's protocol.
    pub facts: Option<ServerFacts>,
    /// Until when keeper's credential holds, while it does.
    pub access_ends_at_ms: Option<u64>,
    /// What the person chose to keep, for that server's home.
    pub choices: Vec<Consent>,
}

impl Seen {
    fn nothing(companion: &Companion, fault: &Fault) -> Self {
        Self {
            status: CompanionStatusVm::not_available(reason(fault), companion.switched_on()),
            facts: None,
            access_ends_at_ms: None,
            choices: Vec::new(),
        }
    }
}

pub(crate) async fn seen(companion: &Companion) -> Seen {
    let facts = match companion.probe().await {
        Ok(facts) => facts,
        Err(fault) => {
            if matches!(fault, Fault::Unavailable(CompanionReason::WrongVersion)) {
                companion
                    .neighbours()
                    .fence_and_clear(CompanionReason::WrongVersion);
                companion.bump_connection_generation();
            }
            return Seen::nothing(companion, &fault);
        }
    };
    let version = Some(companion.clean(&facts.version));
    let answer = |connected, history, reason: Option<CompanionReason>| CompanionStatusVm {
        available: connected,
        enabled: true,
        found: true,
        version: version.clone(),
        connected,
        history,
        reason,
        sentence: match (reason, history) {
            (Some(reason), _) => reason.sentence(),
            (None, HistoryState::Starting) => DRIVES_OPENING,
            (None, _) => "",
        }
        .to_owned(),
    };
    if facts.protocol != PROTOCOL {
        companion
            .neighbours()
            .fence_and_clear(CompanionReason::WrongVersion);
        companion.bump_connection_generation();
        return Seen {
            status: answer(
                false,
                HistoryState::NotChosen,
                Some(CompanionReason::WrongVersion),
            ),
            facts: None,
            access_ends_at_ms: None,
            choices: Vec::new(),
        };
    }
    let refusal_seq_before = companion.neighbours().refusal_seq();
    let grant = companion.ask(|server| server.check()).await;
    if grant == Err(Fault::Unavailable(CompanionReason::Off)) {
        return Seen::nothing(companion, &Fault::Unavailable(CompanionReason::Off));
    }
    match &grant {
        Ok(GrantState::Valid { .. }) => {
            if companion
                .neighbours()
                .unfence_if_unchanged(refusal_seq_before)
            {
                companion.notices().found_well();
            }
        }
        Ok(GrantState::Revoked) | Err(Fault::Unavailable(CompanionReason::Revoked)) => {
            companion
                .neighbours()
                .fence_and_clear(CompanionReason::Revoked);
            companion.bump_connection_generation();
        }
        Ok(GrantState::Expired | GrantState::None)
        | Err(Fault::Unavailable(CompanionReason::NotConnected)) => {
            companion
                .neighbours()
                .fence_and_clear(CompanionReason::NotConnected);
            companion.bump_connection_generation();
        }
        Err(Fault::Unavailable(CompanionReason::WrongVersion)) => {
            companion
                .neighbours()
                .fence_and_clear(CompanionReason::WrongVersion);
            companion.bump_connection_generation();
        }
        Err(_) => {}
    }
    let (history, choices, kept) = history(companion, &facts.environment_id);
    let (access_ends_at_ms, refused) = match grant {
        Ok(GrantState::Valid { expires_at_ms }) => (Some(expires_at_ms), None),
        Ok(GrantState::Revoked) => (None, Some(CompanionReason::Revoked)),
        Ok(GrantState::Expired | GrantState::None) => (None, Some(CompanionReason::NotConnected)),
        Err(fault) => (None, Some(reason(&fault))),
    };
    Seen {
        status: answer(refused.is_none(), history, refused.or(kept)),
        facts: Some(facts),
        access_ends_at_ms,
        choices,
    }
}

/// What history does for the home `environment`: what the person chose there,
/// and the first thing that stops it.
fn history(
    companion: &Companion,
    environment: &str,
) -> (HistoryState, Vec<Consent>, Option<CompanionReason>) {
    let choices = match companion.remembered().consents(environment) {
        Ok(choices) => choices,
        Err(error) => {
            tracing::warn!(%error, "companion: what the person chose to keep could not be read");
            return (
                HistoryState::Stopped,
                Vec::new(),
                Some(CompanionReason::Disk),
            );
        }
    };
    if choices.is_empty() {
        return (
            HistoryState::NotChosen,
            choices,
            Some(CompanionReason::NoConsent),
        );
    }
    let stopped = choices
        .iter()
        .find_map(|choice| companion.health().of(&choice.drive));
    match stopped {
        Some(why) => (HistoryState::Stopped, choices, Some(why.reason())),
        None => {
            let drives = companion.drives();
            let opening = choices.iter().any(|choice| drives.opening(&choice.drive));
            let state = if opening {
                HistoryState::Starting
            } else {
                HistoryState::Keeping
            };
            (state, choices, None)
        }
    }
}
