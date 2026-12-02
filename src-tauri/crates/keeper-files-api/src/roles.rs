//! A `keeper-files` drive's roles on a device and the reference form the
//! settings carry (story 119.4, FR-E119-9, FR-E119-16).
//!
//! A role names a subtree of a drive that one of keeper's surfaces reads
//! through a real path: the notes vault, the recordings root, the voices
//! bank, the sessions zone. `keeper-files` stores the names and never
//! interprets them; a surface reads its own role. The roles live in the
//! device's drive entry, beside the folder path and the pins, and in the
//! device's own file without the folder path or the pins: after a reinstall
//! the roles come back, the folder is asked for again and the pins start
//! from [`default_pin_rules`].
//!
//! A setting that names a drive (`notes.active_vault`, `tasks.ledger_vault`,
//! `recording.destination_profile_id`) carries a [`FilesRef`]:
//! `files:<server>/<domain>/<drive>`, the server's origin normalised as remote
//! URLs are. A device that does not hold that domain and drive keeps the
//! setting unapplied until it does.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The notes vault's role.
pub const NOTES: &str = "notes";
/// The recordings root's role.
pub const RECORDINGS: &str = "recordings";
/// The voices bank's role.
pub const VOICES: &str = "voices";
/// The sessions zone's role.
pub const SESSIONS: &str = "sessions";

/// The prefix of a setting value that names a `keeper-files` drive.
pub const REF_PREFIX: &str = "files:";
/// The prefix of [`FilesRef::drive_id`].
pub const DRIVE_ID_PREFIX: &str = "files-";

/// What the Notes surface says when the vault's notes are in the drive but
/// none is on this device because nothing pins the vault (UX-DR-E119-1).
pub const VAULT_NOT_PINNED_SENTENCE: &str = "This vault's notes are in the drive but not on this \
device: the vault is not pinned here. Pin it to read, search and edit its notes.";

/// A drive's roles: each role's name and the drive-relative folder it names
/// (`""` is the drive's root). Ordered by name, so the device file is stable.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DriveRoles(pub BTreeMap<String, String>);

impl DriveRoles {
    /// The folder `role` names, if the drive carries it.
    #[must_use]
    pub fn get(&self, role: &str) -> Option<&str> {
        self.0.get(role).map(String::as_str)
    }

    /// Whether the drive carries no role.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Set `role` to the drive-relative `folder`, its slashes trimmed.
    pub fn set(&mut self, role: &str, folder: &str) {
        self.0
            .insert(role.to_owned(), folder.trim_matches('/').to_owned());
    }
}

/// A setting's reference to one drive of one domain of one server.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FilesRef {
    /// The server's origin, normalised ([`normalize_origin`]).
    pub server: String,
    /// The domain's name.
    pub domain: String,
    /// The drive's name.
    pub drive: String,
}

impl FilesRef {
    /// The reference to `drive` of `domain` on `server`.
    #[must_use]
    pub fn new(server: &str, domain: &str, drive: &str) -> Self {
        Self {
            server: normalize_origin(server),
            domain: domain.to_owned(),
            drive: drive.to_owned(),
        }
    }

    /// Read a setting value: `files:<server>/<domain>/<drive>`, where
    /// `<server>` is an origin (`scheme://host[:port]`). `None` for any other
    /// value (a git profile's id among them), so the caller keeps reading it
    /// as before.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let rest = value.strip_prefix(REF_PREFIX)?;
        let (scheme, after) = rest.split_once("://")?;
        let (drive_head, drive) = after.rsplit_once('/')?;
        let (host, domain) = drive_head.rsplit_once('/')?;
        if scheme.is_empty() || host.is_empty() || host.contains('/') {
            return None;
        }
        if domain.is_empty() || drive.is_empty() {
            return None;
        }
        Some(Self::new(&format!("{scheme}://{host}"), domain, drive))
    }

    /// Whether `value` is this reference's spelling of a drive (any
    /// spelling of the same origin).
    #[must_use]
    pub fn names(&self, value: &str) -> bool {
        Self::parse(value).is_some_and(|other| other == *self)
    }

    /// The drive's id where keeper's surfaces carry a profile id (a vault's
    /// id, `keeper-file://<id>/…`, a recording row's root): `files-` and the
    /// first 16 bytes of the SHA-256 of [`FilesRef`]'s spelling, in hex. Stable
    /// across devices and reinstalls; never a git profile's ULID.
    #[must_use]
    pub fn drive_id(&self) -> String {
        use sha2::Digest as _;
        use std::fmt::Write as _;
        let digest = sha2::Sha256::digest(self.to_string().as_bytes());
        let mut id = String::from(DRIVE_ID_PREFIX);
        for byte in digest.iter().take(16) {
            let _ = write!(id, "{byte:02x}");
        }
        id
    }
}

impl std::fmt::Display for FilesRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{REF_PREFIX}{}/{}/{}",
            self.server, self.domain, self.drive
        )
    }
}

/// A server's origin as references carry it: scheme and host lowercased,
/// the scheme's default port and any path or trailing `/` dropped.
#[must_use]
pub fn normalize_origin(server: &str) -> String {
    let trimmed = server.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return trimmed.trim_end_matches('/').to_ascii_lowercase();
    };
    let scheme = scheme.to_ascii_lowercase();
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" | "ws" => Some(":80"),
        "https" | "wss" => Some(":443"),
        _ => None,
    };
    let authority = match default_port {
        Some(port) if authority.ends_with(port) => authority
            .strip_suffix(port)
            .unwrap_or(&authority)
            .to_owned(),
        _ => authority,
    };
    format!("{scheme}://{authority}")
}

/// What this device does with a drive's recordings and voices.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeviceUse {
    /// This device records into the drive (the recording Mac).
    pub records: bool,
    /// This device transcribes.
    pub transcribes: bool,
}

/// The pin rules a drive starts from on a device (FR-E119-9), in the pin
/// rules' gitignore dialect over drive-relative paths: the notes vault, the
/// sessions zone, the zone's `_drive.toml` files, `.keeper/keeper.toml`; the
/// recordings root on the recording device and elsewhere each session's
/// `manifest.json` and `transcript.*`; the voices bank on a device that
/// transcribes. A person may remove any of them. A rule holding a `/` is
/// anchored at the drive's root as written: the dialect does not strip a
/// leading `/`, so none is written.
#[must_use]
pub fn default_pin_rules(roles: &DriveRoles, device: DeviceUse) -> Vec<String> {
    let mut rules = vec![".keeper/keeper.toml".to_owned(), "_drive.toml".to_owned()];
    let under = |path: &str, rest: &str| {
        if path.is_empty() {
            format!("**/{rest}")
        } else {
            format!("{path}/**/{rest}")
        }
    };
    let folder = |path: &str| {
        if path.is_empty() {
            "**".to_owned()
        } else {
            format!("{path}/**")
        }
    };
    if let Some(notes) = roles.get(NOTES) {
        rules.push(folder(notes));
    }
    if let Some(sessions) = roles.get(SESSIONS) {
        rules.push(folder(sessions));
    }
    if let Some(recordings) = roles.get(RECORDINGS) {
        if device.records {
            rules.push(folder(recordings));
        } else {
            rules.push(under(recordings, "manifest.json"));
            rules.push(under(recordings, "transcript.*"));
        }
    }
    if device.transcribes {
        if let Some(voices) = roles.get(VOICES) {
            rules.push(folder(voices));
        }
    }
    rules.dedup();
    rules
}

/// The roles a device file carries for one drive: the reference and the
/// roles, never the folder path or the pins (those stay on the device).
/// Unknown fields are ignored, so a later build's entry never makes this
/// build refuse the whole device file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceDrive {
    /// `files:<server>/<domain>/<drive>`.
    pub drive: String,
    /// The drive's roles on this device.
    #[serde(default, skip_serializing_if = "DriveRoles::is_empty")]
    pub roles: DriveRoles,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_round_trips_and_normalises_its_origin() {
        let r = FilesRef::parse("files:HTTPS://HQ.Example:443/tgdrive/main").expect("parse");
        assert_eq!(r.server, "https://hq.example");
        assert_eq!(r.to_string(), "files:https://hq.example/tgdrive/main");
        assert!(r.names("files:https://hq.example/tgdrive/main"));
        assert!(r.names("files:https://hq.example:443/tgdrive/main"));
        assert!(!r.names("files:https://hq.example/tgdrive/other"));
        let port = FilesRef::parse("files:http://127.0.0.1:25203/scratchtg/main").expect("port");
        assert_eq!(port.server, "http://127.0.0.1:25203");
        assert_eq!(port.domain, "scratchtg");
    }

    #[test]
    fn a_git_profile_id_is_not_a_reference() {
        for value in [
            "01K0000000000000000000PROF",
            "files:",
            "files:https://hq/only",
            "files:https:///d/x",
            "files:https://hq/d/",
            "",
        ] {
            assert_eq!(FilesRef::parse(value), None, "{value}");
        }
    }

    #[test]
    fn default_pins_follow_the_roles_and_what_the_device_does() {
        let mut roles = DriveRoles::default();
        roles.set(NOTES, "10-notes/");
        roles.set(SESSIONS, "60-sessions");
        roles.set(VOICES, "70-comms/voices");
        roles.set(RECORDINGS, "recordings");
        let elsewhere = default_pin_rules(&roles, DeviceUse::default());
        assert_eq!(
            elsewhere,
            [
                ".keeper/keeper.toml",
                "_drive.toml",
                "10-notes/**",
                "60-sessions/**",
                "recordings/**/manifest.json",
                "recordings/**/transcript.*",
            ]
        );
        let mac = default_pin_rules(
            &roles,
            DeviceUse {
                records: true,
                transcribes: true,
            },
        );
        assert!(mac.contains(&"recordings/**".to_owned()));
        assert!(mac.contains(&"70-comms/voices/**".to_owned()));
        assert!(!mac.iter().any(|rule| rule.ends_with("manifest.json")));
    }

    #[test]
    fn a_device_drive_never_carries_a_folder_or_pins() {
        let mut roles = DriveRoles::default();
        roles.set(NOTES, "10-notes");
        let entry = DeviceDrive {
            drive: FilesRef::new("https://hq", "tg", "main").to_string(),
            roles,
        };
        let text = toml::to_string(&entry).expect("toml");
        assert_eq!(
            text,
            "drive = \"files:https://hq/tg/main\"\n\n[roles]\nnotes = \"10-notes\"\n"
        );
        // A folder written by anything else is never taken: the entry has no
        // place for it. Ignored rather than refused, so one foreign key
        // never makes the whole device file unreadable.
        let read = toml::from_str::<DeviceDrive>(
            "drive = \"files:https://hq/tg/main\"\nfolder = \"/Users/x\"\n",
        )
        .expect("read");
        assert_eq!(read.drive, "files:https://hq/tg/main");
        assert!(read.roles.is_empty());
        assert!(!toml::to_string(&read).expect("toml").contains("folder"));
    }
}
