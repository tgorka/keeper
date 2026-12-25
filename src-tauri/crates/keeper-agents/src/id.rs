//! Validated Matrix spec identifiers without depending on `matrix-sdk` / `ruma`.
//!
//! `keeper-core` stores and validates Matrix user, room, and event identifiers
//! in agent manifests, labels, session logs, and slash commands without linking
//! the Matrix SDK. Every constructor enforces the Matrix specification grammar
//! (<= 255 bytes, leading sigil, non-empty opaque/localpart, valid server name
//! with optional `:port` or bracketed IPv6).

use std::borrow::Borrow;
use std::fmt;
use std::net::Ipv6Addr;
use std::ops::Deref;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Maximum length of a Matrix identifier in bytes.
pub const ID_MAX_BYTES: usize = 255;

/// Why a string failed Matrix identifier validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdParseError {
    #[error("Matrix identifier exceeds {ID_MAX_BYTES} bytes")]
    TooLong,
    #[error("Matrix identifier is missing its leading sigil '{0}'")]
    MissingSigil(char),
    #[error("Matrix identifier is missing a ':' server delimiter")]
    MissingColon,
    #[error("Matrix identifier has an empty localpart or opaque id")]
    EmptyLocalpart,
    #[error("Matrix identifier contains an invalid character")]
    InvalidCharacters,
    #[error("Matrix identifier has an invalid server name")]
    InvalidServerName,
}

/// Borrowed view of a validated Matrix server name (`host[:port]` or `[ipv6][:port]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServerName<'a>(&'a str);

impl<'a> ServerName<'a> {
    /// Return the server name as a string slice.
    pub fn as_str(&self) -> &'a str {
        self.0
    }
}

impl Deref for ServerName<'_> {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl AsRef<str> for ServerName<'_> {
    fn as_ref(&self) -> &str {
        self.0
    }
}

impl fmt::Display for ServerName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl PartialEq<str> for ServerName<'_> {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for ServerName<'_> {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

/// Validate a Matrix server name: `dns-name | ipv4 | "[" ipv6 "]" [ ":" port ]`.
pub fn validate_server_name(server_name: &str) -> Result<(), IdParseError> {
    if server_name.is_empty() || server_name.len() > 261 {
        return Err(IdParseError::InvalidServerName);
    }

    let end_of_host = if server_name.starts_with('[') {
        let Some(end_of_ipv6) = server_name.find(']') else {
            return Err(IdParseError::InvalidServerName);
        };
        if server_name[1..end_of_ipv6].parse::<Ipv6Addr>().is_err() {
            return Err(IdParseError::InvalidServerName);
        }
        end_of_ipv6 + 1
    } else {
        let end_of_host = server_name.find(':').unwrap_or(server_name.len());
        if end_of_host == 0 {
            return Err(IdParseError::InvalidServerName);
        }
        if server_name[..end_of_host]
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || b == b'-' || b == b'.'))
        {
            return Err(IdParseError::InvalidServerName);
        }
        end_of_host
    };

    if server_name.len() != end_of_host {
        if server_name.as_bytes()[end_of_host] != b':' {
            return Err(IdParseError::InvalidServerName);
        }
        let port = &server_name[end_of_host + 1..];
        if port.is_empty()
            || port.len() > 5
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u16>().is_err()
        {
            return Err(IdParseError::InvalidServerName);
        }
    }

    Ok(())
}

fn has_forbidden_id_char(s: &str) -> bool {
    s.chars().any(|c| c == ' ' || c.is_control())
}

fn validate_user_id(s: &str) -> Result<(), IdParseError> {
    if s.len() > ID_MAX_BYTES {
        return Err(IdParseError::TooLong);
    }
    if !s.starts_with('@') {
        return Err(IdParseError::MissingSigil('@'));
    }
    let Some(colon_idx) = s.find(':') else {
        return Err(IdParseError::MissingColon);
    };
    let localpart = &s[1..colon_idx];
    if localpart.is_empty() {
        return Err(IdParseError::EmptyLocalpart);
    }
    if has_forbidden_id_char(localpart) {
        return Err(IdParseError::InvalidCharacters);
    }
    validate_server_name(&s[colon_idx + 1..])
}

fn validate_room_or_event_id(s: &str, sigil: char) -> Result<(), IdParseError> {
    if s.len() > ID_MAX_BYTES {
        return Err(IdParseError::TooLong);
    }
    let Some(rest) = s.strip_prefix(sigil) else {
        return Err(IdParseError::MissingSigil(sigil));
    };
    if rest.is_empty() {
        return Err(IdParseError::EmptyLocalpart);
    }
    if has_forbidden_id_char(rest) {
        return Err(IdParseError::InvalidCharacters);
    }
    if let Some((opaque, server)) = rest.split_once(':') {
        if opaque.is_empty() {
            return Err(IdParseError::EmptyLocalpart);
        }
        validate_server_name(server)?;
    }
    Ok(())
}

macro_rules! define_matrix_id {
    ($(#[$meta:meta])* $name:ident, $owned:ident, $validator:ident) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        /// Owned alias matching `ruma`'s `Owned*Id` naming convention.
        pub type $owned = $name;

        impl $name {
            /// Parse and validate a Matrix identifier.
            pub fn parse(s: impl AsRef<str>) -> Result<Self, IdParseError> {
                let s = s.as_ref();
                $validator(s)?;
                Ok(Self(s.to_owned()))
            }

            /// Return the identifier as a string slice.
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// Return the identifier as raw UTF-8 bytes.
            pub fn as_bytes(&self) -> &[u8] {
                self.0.as_bytes()
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Debug::fmt(&self.0, f)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl Deref for $name {
            type Target = str;

            fn deref(&self) -> &Self::Target {
                &self.0
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl PartialEq<&$name> for $name {
            fn eq(&self, other: &&$name) -> bool {
                self.0 == other.0
            }
        }

        impl PartialEq<$name> for &$name {
            fn eq(&self, other: &$name) -> bool {
                self.0 == other.0
            }
        }

        impl Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }

        impl FromStr for $name {
            type Err = IdParseError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::parse(s)
            }
        }

        impl TryFrom<&str> for $name {
            type Error = IdParseError;

            fn try_from(s: &str) -> Result<Self, Self::Error> {
                Self::parse(s)
            }
        }

        impl TryFrom<String> for $name {
            type Error = IdParseError;

            fn try_from(s: String) -> Result<Self, Self::Error> {
                $validator(&s)?;
                Ok(Self(s))
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                self.0 == other
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                self.0 == *other
            }
        }

        impl PartialEq<$name> for str {
            fn eq(&self, other: &$name) -> bool {
                self == other.0
            }
        }

        impl PartialEq<$name> for &str {
            fn eq(&self, other: &$name) -> bool {
                *self == other.0
            }
        }

        impl PartialEq<str> for &$name {
            fn eq(&self, other: &str) -> bool {
                self.0 == other
            }
        }

        impl PartialEq<String> for $name {
            fn eq(&self, other: &String) -> bool {
                self.0 == *other
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let s = String::deserialize(deserializer)?;
                Self::try_from(s).map_err(serde::de::Error::custom)
            }
        }
    };
}

fn validate_room_id(s: &str) -> Result<(), IdParseError> {
    validate_room_or_event_id(s, '!')
}

fn validate_event_id(s: &str) -> Result<(), IdParseError> {
    validate_room_or_event_id(s, '$')
}

define_matrix_id!(
    /// A validated Matrix user identifier (`@localpart:server`).
    UserId,
    OwnedUserId,
    validate_user_id
);

impl UserId {
    /// The localpart of the user ID (between `@` and the first `:`).
    pub fn localpart(&self) -> &str {
        let colon = self.0.find(':').unwrap_or(self.0.len());
        &self.0[1..colon]
    }

    /// The server name of the user ID (after the first `:`).
    pub fn server_name(&self) -> ServerName<'_> {
        let colon = self.0.find(':').map_or(self.0.len(), |idx| idx + 1);
        ServerName(&self.0[colon..])
    }
}

define_matrix_id!(
    /// A validated Matrix room identifier (`!opaque[:server]`).
    RoomId,
    OwnedRoomId,
    validate_room_id
);

define_matrix_id!(
    /// A validated Matrix event identifier (`$opaque[:server]`).
    EventId,
    OwnedEventId,
    validate_event_id
);

/// Parse a Matrix user identifier (`@localpart:server`) or an MSC2312 user URI
/// (`matrix:u/<localpart>:<server>` / `matrix:user/<localpart>:<server>`),
/// matching `ruma::MatrixUri::parse` query and path semantics.
pub fn parse_person_or_matrix_uri(input: &str) -> Option<OwnedUserId> {
    let trimmed = input.trim();
    if let Ok(user) = UserId::parse(trimmed) {
        return Some(user);
    }

    let url = url::Url::parse(trimmed).ok()?;
    if url.scheme() != "matrix" {
        return None;
    }

    let mut has_action = false;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "via" => validate_server_name(value.as_ref()).ok()?,
            "action" => {
                if has_action {
                    return None;
                }
                has_action = true;
            }
            _ => return None,
        }
    }

    let path = url.path();
    let path = path.strip_prefix('/').unwrap_or(path);
    let path = path.strip_suffix('/').unwrap_or(path);
    let (kind, encoded_mxid) = path.split_once('/')?;
    if !matches!(kind, "u" | "user") || encoded_mxid.is_empty() || encoded_mxid.contains('/') {
        return None;
    }

    let decoded = percent_encoding::percent_decode_str(encoded_mxid)
        .decode_utf8()
        .ok()?;
    let candidate = format!("@{decoded}");
    UserId::parse(&candidate).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_user_room_event_ids() {
        let u = UserId::parse("@alice:example.org").expect("user");
        assert_eq!(u.as_str(), "@alice:example.org");
        assert_eq!(u.localpart(), "alice");
        assert_eq!(u.server_name().as_str(), "example.org");
        assert_eq!(u, "@alice:example.org");

        let u_port = UserId::parse("@bob:matrix.example.org:8448").expect("port");
        assert_eq!(u_port.server_name().as_str(), "matrix.example.org:8448");

        let u_ipv6 = UserId::parse("@carol:[::1]:8448").expect("ipv6");
        assert_eq!(u_ipv6.server_name().as_str(), "[::1]:8448");

        assert!(RoomId::parse("!room1:example.org").is_ok());
        assert!(RoomId::parse("!v12roomid").is_ok());
        assert!(EventId::parse("$ev1:example.org").is_ok());
        assert!(EventId::parse("$v4eventid").is_ok());
    }

    #[test]
    fn rejects_invalid_ids() {
        for bad in [
            "",
            "alice:example.org",
            "@:example.org",
            "@alice:",
            "@alice:bad host",
            "@alice:[not-ipv6]:8448",
            "@alice:[::1]x",
            "@alice:example.org:99999",
            "@alice:example.org:00000080",
            "@alice:example.org:+80",
            "@alice::8448",
            "@alice\nevil:example.org",
            "@alice bob:example.org",
            "@alice\x1b:example.org",
            &format!("@{}:example.org", "a".repeat(250)),
        ] {
            assert!(UserId::parse(bad).is_err(), "expected err for {bad:?}");
        }
        for bad in [
            "",
            "!",
            "!:example.org",
            "!a:bad host",
            "!foo bar:example.org",
            "!foo\nbar:example.org",
            "room:example.org",
        ] {
            assert!(RoomId::parse(bad).is_err(), "expected err for {bad:?}");
        }
        for bad in [
            "",
            "$",
            "$:example.org",
            "$a:bad host",
            "$evil\nforged",
            "ev:example.org",
        ] {
            assert!(EventId::parse(bad).is_err(), "expected err for {bad:?}");
        }
    }

    #[test]
    fn parses_person_or_matrix_uri() {
        assert_eq!(
            parse_person_or_matrix_uri("  @ana:example.org "),
            Some(UserId::parse("@ana:example.org").expect("u"))
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:u/ana:example.org"),
            Some(UserId::parse("@ana:example.org").expect("u"))
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:u/ana:example.org?action=chat"),
            Some(UserId::parse("@ana:example.org").expect("u"))
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:user/ana:example.org"),
            Some(UserId::parse("@ana:example.org").expect("u"))
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:/u/ana:example.org/"),
            Some(UserId::parse("@ana:example.org").expect("u"))
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:///u/ana:example.org"),
            Some(UserId::parse("@ana:example.org").expect("u"))
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:u/100%:example.org"),
            Some(UserId::parse("@100%:example.org").expect("u"))
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:u/ana:example.org?via=example.org"),
            Some(UserId::parse("@ana:example.org").expect("u"))
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:u/ana:example.org?foo=bar"),
            None
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:u/ana:example.org?action=chat&action=join"),
            None
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:u/ana:example.org?via=bad%20host"),
            None
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:u/a%2Fb:example.org"),
            Some(UserId::parse("@a/b:example.org").expect("u"))
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:r/room:example.org"),
            None
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix://u/ana:example.org"),
            None
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:u/ana:example.org/extra"),
            None
        );
        assert_eq!(parse_person_or_matrix_uri("ana"), None);
        // Multibyte UTF-8 where byte index 7 falls inside a char must never panic.
        assert_eq!(parse_person_or_matrix_uri("😀😀"), None);
        assert_eq!(parse_person_or_matrix_uri("ąćęłńó"), None);
        assert_eq!(parse_person_or_matrix_uri("日本語テスト"), None);
        // Control characters / spaces / invalid percent escapes are rejected.
        assert_eq!(
            parse_person_or_matrix_uri("matrix:u/alice%0Aevil:example.org"),
            None
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:u/alice%20bob:example.org"),
            None
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:u/alice%00:example.org"),
            None
        );
        assert_eq!(
            parse_person_or_matrix_uri("matrix:u/alice%FF:example.org"),
            None
        );
    }

    #[test]
    fn serde_round_trip_validates_on_deserialize() {
        let id = UserId::parse("@alice:example.org").expect("u");
        let json = serde_json::to_string(&id).expect("ser");
        assert_eq!(json, "\"@alice:example.org\"");
        let back: OwnedUserId = serde_json::from_str(&json).expect("de");
        assert_eq!(back, id);
        assert!(serde_json::from_str::<OwnedUserId>("\"not-a-user\"").is_err());
    }
}
