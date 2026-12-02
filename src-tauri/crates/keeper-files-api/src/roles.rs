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

    /// Set `role` to the drive-relative `folder`, its surrounding whitespace
    /// and trailing slashes trimmed, when [`check_role_folder`] admits it
    /// and it overlaps no other role's folder. A refused role leaves the
    /// roles as they were.
    ///
    /// # Errors
    /// [`RoleRefused`] naming the role, its folder and why.
    pub fn set(&mut self, role: &str, folder: &str) -> Result<(), RoleRefused> {
        let refused = |reason: String| RoleRefused {
            role: role.to_owned(),
            folder: folder.to_owned(),
            reason,
        };
        let folder = check_role_folder(folder).map_err(refused)?;
        if let Some((other, theirs)) = self
            .0
            .iter()
            .find(|(other, theirs)| other.as_str() != role && folders_overlap(&folder, theirs))
        {
            return Err(refused(format!(
                "it overlaps the {other} role's folder {theirs:?}: one folder holds one role"
            )));
        }
        self.0.insert(role.to_owned(), folder);
        Ok(())
    }

    /// These roles as [`DriveRoles::set`] admits them, in name order: the
    /// roles kept and each one refused. A role overlapping one kept before
    /// it is the one refused.
    #[must_use]
    pub fn admitted(&self) -> (Self, Vec<RoleRefused>) {
        let mut kept = Self::default();
        let mut refused = Vec::new();
        for (role, folder) in &self.0 {
            if let Err(refusal) = kept.set(role, folder) {
                refused.push(refusal);
            }
        }
        (kept, refused)
    }

    /// Whether every role is admitted as written ([`DriveRoles::admitted`]).
    ///
    /// # Errors
    /// The first [`RoleRefused`], or a role whose stored spelling is not
    /// the one [`DriveRoles::set`] would store.
    pub fn check(&self) -> Result<(), RoleRefused> {
        let (kept, refused) = self.admitted();
        if let Some(first) = refused.into_iter().next() {
            return Err(first);
        }
        match self
            .0
            .iter()
            .find(|(role, folder)| kept.get(role) != Some(folder.as_str()))
        {
            Some((role, folder)) => Err(RoleRefused {
                role: role.clone(),
                folder: folder.clone(),
                reason: "it is not written in its plain form (no surrounding spaces or \
                         trailing slash)"
                    .to_owned(),
            }),
            None => Ok(()),
        }
    }
}

/// A role whose folder keeper refuses ([`DriveRoles::set`]).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the {role} role's folder {folder:?} is refused: {reason}")]
pub struct RoleRefused {
    /// The role.
    pub role: String,
    /// The folder as it was given.
    pub folder: String,
    /// Why.
    pub reason: String,
}

/// A role's folder in its stored form, or why it is refused: a plain
/// drive-relative path — never absolute, never a `..`, `.` or empty
/// segment, never a backslash (a separator on Windows, so one device file
/// means the same everywhere) — the rule a git profile's notes, recordings
/// and sessions subfolders follow, over [`keeper_paths::plain_segments`].
/// `""` is the drive's root.
///
/// # Errors
/// The reason, in words.
pub fn check_role_folder(folder: &str) -> Result<String, String> {
    let trimmed = folder.trim();
    if trimmed.starts_with('/') || std::path::Path::new(trimmed).is_absolute() {
        return Err("it must be relative to the drive's folder".to_owned());
    }
    if trimmed.contains('\\') {
        return Err("it must separate folders with `/`, never `\\`".to_owned());
    }
    let plain = trimmed.trim_end_matches('/');
    keeper_paths::plain_segments(plain).map_err(|_| {
        "it must name a folder inside the drive: no `..`, `.` or empty segment".to_owned()
    })?;
    Ok(plain.to_owned())
}

/// Whether one drive-relative folder is the other or holds it, segment by
/// segment and ASCII case folded (as a git profile's overlap rule: `rec` is
/// no ancestor of `recordings`, and `Notes` is `notes` on APFS). The root
/// `""` holds every folder.
fn folders_overlap(a: &str, b: &str) -> bool {
    let a = a.split('/').filter(|s| !s.is_empty());
    let b = b.split('/').filter(|s| !s.is_empty());
    a.zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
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
/// leading `/`, so none is written. The folder is a literal name, never a
/// pattern: its glob metacharacters (`Notes [old]`, `Notes {2024}`) are
/// escaped ([`globset::escape`], the pin rules' own matcher).
#[must_use]
pub fn default_pin_rules(roles: &DriveRoles, device: DeviceUse) -> Vec<String> {
    let mut rules = vec![".keeper/keeper.toml".to_owned(), "_drive.toml".to_owned()];
    let under = |path: &str, rest: &str| {
        if path.is_empty() {
            format!("**/{rest}")
        } else {
            format!("{}/**/{rest}", globset::escape(path))
        }
    };
    let folder = |path: &str| {
        if path.is_empty() {
            "**".to_owned()
        } else {
            format!("{}/**", globset::escape(path))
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
        roles.set(NOTES, "10-notes/").expect("notes");
        roles.set(SESSIONS, "60-sessions").expect("sessions");
        roles.set(VOICES, "70-comms/voices").expect("voices");
        roles.set(RECORDINGS, "recordings").expect("recordings");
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
    fn a_role_folder_outside_the_drive_or_overlapping_another_is_refused() {
        let mut roles = DriveRoles::default();
        roles.set(NOTES, "10-notes").expect("notes");
        for bad in [
            "../../outside-notes",
            "a/../../b",
            "/etc",
            "/",
            "./x",
            "a//b",
            "a\\..\\b",
        ] {
            let refused = roles.set(SESSIONS, bad).expect_err(bad);
            assert_eq!(
                (refused.role.as_str(), refused.folder.as_str()),
                (SESSIONS, bad)
            );
        }
        // The same folder, one holding the other, either way, any case.
        for overlapping in ["10-notes", "10-NOTES/inbox", "", "10-notes/sessions"] {
            roles.set(SESSIONS, overlapping).expect_err(overlapping);
        }
        roles
            .set(RECORDINGS, "10-notes-old")
            .expect("a sibling sharing a prefix");
        assert_eq!(
            roles.get(SESSIONS),
            None,
            "a refusal leaves the roles as they were"
        );
        // A role moved within its own folder is no overlap with itself.
        roles.set(NOTES, "10-notes/vault").expect("moved");
        // `/` alone is absolute, never a spelling of the drive's root.
        DriveRoles::default()
            .set(NOTES, "/")
            .expect_err("lone slash");
        DriveRoles::default().set(NOTES, "").expect("the root");

        // A restored set keeps what is admitted and names what is not.
        let mut carried = BTreeMap::new();
        carried.insert(NOTES.to_owned(), "10-notes".to_owned());
        carried.insert(RECORDINGS.to_owned(), "../elsewhere".to_owned());
        carried.insert(SESSIONS.to_owned(), "10-notes/s".to_owned());
        carried.insert(VOICES.to_owned(), "/abs".to_owned());
        let carried = DriveRoles(carried);
        let (kept, refused) = carried.admitted();
        assert_eq!(kept.0.len(), 1);
        assert_eq!(kept.get(NOTES), Some("10-notes"));
        let names: Vec<_> = refused.iter().map(|r| r.role.as_str()).collect();
        assert_eq!(names, [RECORDINGS, SESSIONS, VOICES]);
        assert!(carried.check().is_err());
        assert!(kept.check().is_ok());
        let mut unplain = BTreeMap::new();
        unplain.insert(NOTES.to_owned(), "10-notes/".to_owned());
        assert!(DriveRoles(unplain).check().is_err());
    }

    #[test]
    fn a_role_folder_is_escaped_in_its_pin_rules() {
        let mut roles = DriveRoles::default();
        roles.set(NOTES, "Notes [old]").expect("notes");
        roles.set(RECORDINGS, "rec {2024}").expect("recordings");
        let rules = default_pin_rules(&roles, DeviceUse::default());
        let matches = |path: &str| {
            rules.iter().any(|rule| {
                globset::GlobBuilder::new(rule)
                    .literal_separator(true)
                    .build()
                    .expect("glob")
                    .compile_matcher()
                    .is_match(path)
            })
        };
        assert!(matches("Notes [old]/a.md"));
        assert!(!matches("Notes o/a.md"), "a bracket is not a class");
        assert!(matches("rec {2024}/s1/manifest.json"));
        assert!(!matches("rec 2024/s1/manifest.json"));
    }

    #[test]
    fn a_device_drive_never_carries_a_folder_or_pins() {
        let mut roles = DriveRoles::default();
        roles.set(NOTES, "10-notes").expect("notes");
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
