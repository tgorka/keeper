//! What Settings › Agents draws of the agents server (UX-DR-E106-1): the
//! server row, one status line per database, this device, the devices of the
//! person and a pairing code. Every sentence is Rust's; the webview decides
//! none of them. No view model carries a token.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use keeper_ports::LinkState;

/// Where this device stands with the agents server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum HqPhase {
    /// `agents.server_url` is blank or absent.
    NoServer,
    /// The stored address is one keeper will not contact.
    Refused,
    /// The desktop keyring is locked or did not answer, so this device's
    /// pairing cannot be read yet. Nothing is deleted and no pairing is
    /// offered; keeper connects by itself once the keyring answers.
    KeyringClosed,
    /// An address, and no pairing for it on this device.
    NotPaired,
    /// Paired; the databases carry their own state.
    Paired,
    /// The server does not know this device: it was removed, or something else
    /// answers there now. It is asked again.
    Removed,
}

/// One database's state on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum HqDatabaseState {
    Connecting,
    Connected,
    Offline,
    /// The device's token no longer opens it; the replica stays readable.
    NotOpen,
    /// The server does not know this device; the replica stays readable.
    Removed,
    /// No server address is set: the replica stays readable and written to,
    /// and what is written waits in its outbox.
    NoServer,
    /// The copy on this device does not open. It is left as it is.
    Unopened,
}

/// One database the device holds a replica of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HqDatabaseVm {
    pub name: String,
    pub state: HqDatabaseState,
    /// Commits written here the server has not taken yet.
    pub waiting: u32,
    /// The status line, in keeper's words.
    pub sentence: String,
}

/// This device, as the server knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HqThisDeviceVm {
    pub client_id: String,
    /// The name the person's devices list it by.
    pub name: String,
}

/// Whose domains are held here, as this device's own disk says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", tag = "kind")]
#[ts(export)]
pub enum HqHolderVm {
    Nobody,
    // `clientId` is this device's credential for them: another one after each sign-in.
    #[serde(rename_all = "camelCase")]
    Person {
        server: String,
        actor_id: String,
        client_id: String,
    },
    /// Local startup failed before this device's holder could be read from disk or keychain.
    Failed,
}

/// The agents server as Settings shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HqStatusVm {
    /// The stored address, normalised; `None` when blank.
    pub server: Option<String>,
    pub phase: HqPhase,
    /// The server row's line.
    pub sentence: String,
    pub device: Option<HqThisDeviceVm>,
    pub databases: Vec<HqDatabaseVm>,
    /// Commits waiting on this device that no server takes: the local
    /// replica's, and with no address set every held replica's.
    pub waiting_here: u32,
    /// The person's devices, from the replicated directory; follows it.
    pub devices: Vec<HqDeviceVm>,
    /// A pairing link opened on this device and not yet confirmed: the
    /// server's host it would pair with.
    pub offer: Option<String>,
    /// Whether this device gets its credential by signing in (109.6).
    pub sign_in: HqSignInVm,
    // Whose domains this device holds, also while no address is set; absent until that
    // was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub holder: Option<HqHolderVm>,
}

/// Where this device stands with signing in to the agents server (109.6,
/// Q109-01 a): the account's sign-in exchanged once for the device's
/// credential, with no code to type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum HqSignInState {
    /// No account is set up, no server is set, or the server offers no
    /// sign-in: a pairing code is the way in.
    Unavailable,
    /// The account is set up and the server trusts its sign-in, but nobody
    /// is signed in: signing in connects this device.
    SignedOut,
    /// keeper is checking the server and signing this device in now.
    Enrolling,
    /// This device's credential comes from the account's sign-in.
    Enrolled,
    /// This device's credential comes from a sign-in under its old name
    /// (R-HQ-94): signing in again gives the server the new one.
    Renamed,
    /// Signing in did not work; the sentence says why. A pairing code still
    /// works.
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HqSignInVm {
    pub state: HqSignInState,
    /// The effective name is not yet acknowledged by the existing credential.
    pub name_pending: bool,
    /// The line Settings shows under the server, when there is one.
    pub sentence: Option<String>,
}

impl HqSignInVm {
    pub fn unavailable() -> HqSignInVm {
        HqSignInVm {
            state: HqSignInState::Unavailable,
            name_pending: false,
            sentence: None,
        }
    }
}

/// One "new device" notice (S-ID-8): another of the person's devices that
/// signed in, was adopted by a sign-in, or redeemed a pairing code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HqEnrolmentVm {
    pub client_id: String,
    pub sentence: String,
    #[ts(type = "number")]
    pub at_ms: i64,
}

/// One of the person's devices, read from a database's `clients` rows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HqDeviceVm {
    pub client_id: String,
    pub name: String,
    /// When it was paired, in ms since the epoch.
    #[ts(type = "number | null")]
    pub added_at_ms: Option<i64>,
    pub this_device: bool,
    /// Removed: listed until the directory forgets it, never revocable again.
    pub revoked: bool,
    /// Whether it shares what it uses, as far as this device hears.
    #[serde(default)]
    pub sharing: HqSharing,
    /// What it shares now. `null` where it shares nothing, and where this
    /// keeper cannot read what it shares.
    #[serde(default)]
    pub figures: Option<DeviceFiguresVm>,
}

/// Whether one of the person's devices shares its figures (D-91).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum HqSharing {
    /// This device does not hear the others now: it has no connection to a
    /// drive that is the person's own.
    #[default]
    Unknown,
    /// None was heard of it since keeper started.
    Nothing,
    /// It shared and is not heard any more. Nothing says why: it is away, or
    /// its person switched it off there.
    Away,
    Shares,
}

/// What one of the person's devices says it uses, measured at `atMs` by its
/// own clock. A figure it could not read is `null`, never 0, and no process is
/// named.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DeviceFiguresVm {
    #[ts(type = "number")]
    pub at_ms: i64,
    /// Of the whole device, 0 to 100, as keeper's own below.
    pub cpu_percent: Option<f32>,
    #[ts(type = "number | null")]
    pub memory_used_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub memory_total_bytes: Option<u64>,
    /// Of the disk that holds keeper's data.
    #[ts(type = "number | null")]
    pub disk_free_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub disk_total_bytes: Option<u64>,
    /// Of keeper and everything it started, together.
    pub keeper_cpu_percent: Option<f32>,
    #[ts(type = "number | null")]
    pub keeper_memory_bytes: Option<u64>,
}

/// A code another device of this person can redeem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HqPairCodeVm {
    /// The code in groups of four.
    pub code: String,
    /// The QR, as an SVG drawn on a white card; `None` when it would not fit.
    pub qr_svg: Option<String>,
    #[ts(type = "number")]
    pub expires_at_ms: i64,
}

fn waiting_clause(waiting: u32) -> String {
    match waiting {
        0 => String::new(),
        1 => " 1 change waits on this device.".to_owned(),
        n => format!(" {n} changes wait on this device."),
    }
}

/// The server row's line while a device without a credential gets one by
/// signing in rather than by a code (109.6).
pub fn not_connected_sentence(host: &str, waiting_here: u32) -> String {
    format!(
        "This device is not connected to {host} yet.{}",
        waiting_clause(waiting_here)
    )
}

/// A database's state and line from its replica's link and outbox, whether
/// an address is set to link it to, and what the server last said about the
/// device and the database.
pub fn database_vm(
    name: &str,
    link: LinkState,
    outbox: usize,
    linkable: bool,
    open: bool,
    removed: bool,
) -> HqDatabaseVm {
    let waiting = u32::try_from(outbox).unwrap_or(u32::MAX);
    let (state, line) = if removed {
        (
            HqDatabaseState::Removed,
            "The server does not recognise this device; keeper keeps asking. What it holds stays \
             here."
                .to_owned(),
        )
    } else if !linkable {
        (
            HqDatabaseState::NoServer,
            "No server is set; what you write here waits on this device.".to_owned(),
        )
    } else if !open {
        (
            HqDatabaseState::NotOpen,
            "Not open to this device any more; what it holds stays readable here.".to_owned(),
        )
    } else {
        match link {
            LinkState::Connected => (HqDatabaseState::Connected, "Connected.".to_owned()),
            LinkState::Offline => (
                HqDatabaseState::Offline,
                "Can't reach the server; keeper keeps trying.".to_owned(),
            ),
            // A refusal the discovery has not judged yet, or a replica
            // still opening.
            LinkState::Connecting | LinkState::Refused | LinkState::Local | LinkState::Closed => {
                (HqDatabaseState::Connecting, "Connecting…".to_owned())
            }
        }
    };
    HqDatabaseVm {
        name: name.to_owned(),
        state,
        waiting,
        sentence: format!("{line}{}", waiting_clause(waiting)),
    }
}

/// A drive whose copy on this device does not open. keeper cannot look into it, so it says no
/// number of what waits there, and never sets it aside or fetches it anew by itself.
const UNOPENED_SENTENCE: &str = "This device's copy of this drive does not open, so the drive is \
     closed here. keeper left it as it is, because changes not sent yet may be in it, and keeps \
     trying. If a restart does not help, do not remove keeper from this device: those changes \
     would go with it. On a computer, copy keeper's data folder first.";

/// The same, where the disk has no room.
const FULL_SENTENCE: &str = "This device's disk is full, so its copy of this drive does not open \
     and the drive is closed here. Make some room: keeper then opens it by itself, with what \
     waits in it.";

/// The same, of a copy a newer keeper wrote.
const NEWER_SENTENCE: &str = "A newer keeper wrote this device's copy of this drive, so this one \
     does not open it and the drive is closed here. keeper left the copy as it is, for changes \
     that were not sent yet may be in it. Update keeper.";

/// The same, of a copy made while this device was connected as another one.
const ANOTHERS_SENTENCE: &str = "This device's copy of this drive was made before the device was \
     connected anew, and opens only as it was connected then, so the drive is closed here. keeper \
     left the copy as it is, for changes that were not sent yet may be in it.";

/// What was written here before the device was paired, where its copy does not open.
pub(crate) const LOCAL_UNOPENED_SENTENCE: &str = "What was written here before this device was \
     connected does not open. keeper left it as it is, and tries again by itself.";

/// What is said of a copy that does not open because of `why`, the opener's own words.
pub(crate) fn unopened_said(why: &str) -> &'static str {
    let has = |words: &[&str]| words.iter().any(|word| why.contains(word));
    if has(&["client.storage_full", "disk is full", "No space left"]) {
        FULL_SENTENCE
    } else if has(&["client.schema_downgrade"]) {
        NEWER_SENTENCE
    } else if has(&["client.identity_mismatch"]) {
        ANOTHERS_SENTENCE
    } else {
        UNOPENED_SENTENCE
    }
}

/// The line of a database whose copy does not open, of which `said` is said.
pub(crate) fn unopened_vm(name: &str, said: &str) -> HqDatabaseVm {
    HqDatabaseVm {
        name: name.to_owned(),
        state: HqDatabaseState::Unopened,
        waiting: 0,
        sentence: said.to_owned(),
    }
}

/// What removing a server's copies costs. No number: saves of files wait in a queue of their
/// own, which the count of a replica's outbox does not know.
pub(crate) const GOES_WITH_THE_COPIES: &str =
    "What was not sent yet goes with them, saves of files too.";

/// The server row's line for a phase. `host` is the server's host and port.
pub fn phase_sentence(phase: HqPhase, host: Option<&str>, waiting_here: u32) -> String {
    let raw_host = host;
    let host = host.unwrap_or("the server");
    match phase {
        HqPhase::NoServer => format!(
            "No server is set. What you write to your agents waits on this device.{}",
            waiting_clause(waiting_here)
        ),
        HqPhase::Refused => "keeper will not contact this address.".to_owned(),
        HqPhase::KeyringClosed => match raw_host {
            Some(host) => format!(
                "Your desktop keyring is closed, so keeper cannot read this device's pairing for \
                 {host}. Unlock it and keeper will connect by itself.{}",
                waiting_clause(waiting_here)
            ),
            None => format!(
                "Your desktop keyring is closed, so keeper cannot read this device's pairing. \
                 Unlock it and keeper will connect by itself.{}",
                waiting_clause(waiting_here)
            ),
        },
        HqPhase::NotPaired => format!(
            "This device is not paired with {host}. Type the code a paired device shows under \
             Add a device.{}",
            waiting_clause(waiting_here)
        ),
        HqPhase::Paired => format!("Paired with {host}."),
        HqPhase::Removed => format!(
            "{host} does not recognise this device, so nothing syncs. keeper keeps asking by \
             itself, and what this device holds stays here. If someone removed it there, remove \
             this server's copies and connect it again. {GOES_WITH_THE_COPIES}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_database_line_follows_its_link_and_what_the_server_said() {
        let vm =
            |link, outbox, open, removed| database_vm("alpha", link, outbox, true, open, removed);
        assert_eq!(
            vm(LinkState::Connected, 0, true, false).state,
            HqDatabaseState::Connected
        );
        assert_eq!(
            vm(LinkState::Connected, 0, true, false).sentence,
            "Connected."
        );
        let offline = vm(LinkState::Offline, 3, true, false);
        assert_eq!(offline.state, HqDatabaseState::Offline);
        assert_eq!(offline.waiting, 3);
        assert_eq!(
            offline.sentence,
            "Can't reach the server; keeper keeps trying. 3 changes wait on this device."
        );
        assert_eq!(
            vm(LinkState::Refused, 0, true, false).state,
            HqDatabaseState::Connecting
        );
        // What the server said wins over the link.
        assert_eq!(
            vm(LinkState::Connected, 0, false, false).state,
            HqDatabaseState::NotOpen
        );
        assert_eq!(
            vm(LinkState::Refused, 1, false, true).state,
            HqDatabaseState::Removed
        );
        assert!(vm(LinkState::Refused, 1, true, true)
            .sentence
            .ends_with("1 change waits on this device."));
        // With no address, what is held waits, whatever the server last said.
        let unset = database_vm("alpha", LinkState::Local, 2, false, false, false);
        assert_eq!(unset.state, HqDatabaseState::NoServer);
        assert_eq!(
            unset.sentence,
            "No server is set; what you write here waits on this device. 2 changes wait on this \
             device."
        );
        assert_eq!(
            database_vm("alpha", LinkState::Local, 0, false, true, true).state,
            HqDatabaseState::Removed
        );
    }

    #[test]
    fn the_no_server_line_says_writes_wait_here() {
        assert_eq!(
            phase_sentence(HqPhase::NoServer, None, 0),
            "No server is set. What you write to your agents waits on this device."
        );
        assert!(
            phase_sentence(HqPhase::NoServer, None, 2).ends_with("2 changes wait on this device.")
        );
        assert!(phase_sentence(HqPhase::Removed, Some("hq.example.org"), 0)
            .starts_with("hq.example.org does not recognise this device, so nothing syncs."));
        assert!(
            phase_sentence(HqPhase::Removed, Some("hq.example.org"), 0)
                .ends_with(GOES_WITH_THE_COPIES),
            "always, and with no number: nobody has counted what waits"
        );
        assert!(
            phase_sentence(HqPhase::Paired, Some("hq.example.org"), 0)
                == "Paired with hq.example.org."
        );
        assert_eq!(
            phase_sentence(HqPhase::KeyringClosed, Some("hq.example.org"), 0),
            "Your desktop keyring is closed, so keeper cannot read this device's pairing for \
             hq.example.org. Unlock it and keeper will connect by itself."
        );
        assert!(phase_sentence(HqPhase::KeyringClosed, None, 1)
            .ends_with("1 change waits on this device."));
    }
}
