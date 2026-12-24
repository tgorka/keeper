//! `keeper-matrix` — keeper's Matrix SDK layer, extracted from `keeper-core`.
//!
//! Owns the Matrix client lifecycle (`account`, `auth`), bridges (`bridge`,
//! `bridges`), timeline and inbox projections (`timeline`, `inbox`, `drafts`,
//! `media`, `backup`, `verification`), send and privacy gates (`send`,
//! `signals`, `notify`, `badge`), and legacy agent-room metadata
//! (`old_agent_rooms`). Tauri-free; reaches OS capabilities through
//! [`keeper_core::platform::Platform`].

// matrix-sdk's deeply-nested async futures (Client build + Timeline subscribe)
// overflow rustc's default type-layout recursion depth; raise it for this crate.
#![recursion_limit = "256"]

pub mod account;
pub mod auth;
pub mod backup;
pub mod badge;
pub mod bridge;
pub mod bridges;
pub mod drafts;
pub mod inbox;
pub mod media;
pub mod notify;
pub mod old_agent_rooms;
pub mod send;
pub mod signals;
#[cfg(test)]
pub(crate) mod testing;
pub mod timeline;
pub mod verification;

#[cfg(test)]
mod id_parity_tests {
    use keeper_core::agents::id::{
        parse_person_or_matrix_uri, EventId as CoreEventId, RoomId as CoreRoomId,
        UserId as CoreUserId,
    };
    use matrix_sdk::ruma::{
        EventId as RumaEventId, MatrixToUri, MatrixUri, RoomId as RumaRoomId, UserId as RumaUserId,
    };

    #[test]
    fn core_user_id_matches_ruma_on_valid_and_invalid_vectors() {
        let valid = [
            "@alice:example.org",
            "@a:h",
            "@bob.smith_1-2/3=4+5:matrix.example.org:8448",
            "@carol:[::1]",
            "@carol:[2001:db8::1]:8448",
            "@dave:127.0.0.1:8008",
            "@UpperCase:example.org",
        ];
        for raw in valid {
            let core = CoreUserId::parse(raw).unwrap_or_else(|e| panic!("core failed {raw}: {e}"));
            let ruma = RumaUserId::parse(raw).unwrap_or_else(|e| panic!("ruma failed {raw}: {e}"));
            assert_eq!(core.as_str(), ruma.as_str(), "as_str mismatch for {raw}");
            assert_eq!(
                core.localpart(),
                ruma.localpart(),
                "localpart mismatch for {raw}"
            );
            assert_eq!(
                core.server_name().as_str(),
                ruma.server_name().as_str(),
                "server_name mismatch for {raw}"
            );
        }

        let invalid = [
            "",
            "alice:example.org",
            "!alice:example.org",
            "@alice",
            "@alice:",
            "@alice::8448",
            "@alice:bad host",
            "@alice:[not-an-ip]:8448",
            "@alice:example.org:99999",
            "@alice:example.org:65536",
            "@alice:example.org:abc",
            "@alice:[::1]x",
            "@alice\0:example.org",
        ];
        for raw in invalid {
            assert!(
                CoreUserId::parse(raw).is_err(),
                "core should reject {raw:?}"
            );
            assert!(
                RumaUserId::parse(raw).is_err(),
                "ruma should reject {raw:?}"
            );
        }
        // `keeper-core` additionally rejects control chars, spaces, >5-digit
        // ports, and >255-byte IDs directly (while `matrix-sdk` enables
        // ruma's `compat-arbitrary-length-ids`).
        let overlong = format!("@{}:example.org", "a".repeat(250));
        for stricter in [
            overlong.as_str(),
            "@alice:example.org:00000080",
            "@alice\nevil:example.org",
            "@alice bob:example.org",
        ] {
            assert!(
                CoreUserId::parse(stricter).is_err(),
                "core should reject {stricter:?}"
            );
        }
        // Exact 255-byte boundary is accepted, 256-byte is rejected.
        let at_255 = format!("@{}:example.org", "a".repeat(255 - 13));
        assert_eq!(at_255.len(), 255);
        assert!(CoreUserId::parse(&at_255).is_ok());
        let at_256 = format!("@{}:example.org", "a".repeat(256 - 13));
        assert_eq!(at_256.len(), 256);
        assert!(CoreUserId::parse(&at_256).is_err());
    }

    #[test]
    fn core_room_and_event_id_match_ruma_on_valid_and_invalid_vectors() {
        let valid_rooms = [
            "!room:example.org",
            "!a:h",
            "!opaque_v12_room_id",
            "!room:127.0.0.1:8008",
            "!room:[::1]:8448",
        ];
        for raw in valid_rooms {
            assert!(CoreRoomId::parse(raw).is_ok(), "core room {raw}");
            assert!(RumaRoomId::parse(raw).is_ok(), "ruma room {raw}");
        }

        let invalid_rooms = [
            "",
            "room:example.org",
            "@room:example.org",
            "!room\0:example.org",
        ];
        for raw in invalid_rooms {
            assert!(CoreRoomId::parse(raw).is_err(), "core reject room {raw:?}");
            assert!(RumaRoomId::parse(raw).is_err(), "ruma reject room {raw:?}");
        }
        let overlong_room = format!("!{}:example.org", "r".repeat(250));
        assert!(CoreRoomId::parse(&overlong_room).is_err());

        let valid_events = [
            "$ev:example.org",
            "$a:h",
            "$v4EventIdWithoutServerName",
            "$ev:matrix.example.org:8448",
            "$ev:[::1]:8448",
        ];
        for raw in valid_events {
            assert!(CoreEventId::parse(raw).is_ok(), "core event {raw}");
            assert!(RumaEventId::parse(raw).is_ok(), "ruma event {raw}");
        }

        let invalid_events = [
            "",
            "ev:example.org",
            "!ev:example.org",
            "$ev:bad host",
            "$ev:example.org:99999",
        ];
        for raw in invalid_events {
            assert!(
                CoreEventId::parse(raw).is_err(),
                "core reject event {raw:?}"
            );
            assert!(
                RumaEventId::parse(raw).is_err(),
                "ruma reject event {raw:?}"
            );
        }
        let overlong_event = format!("${}:example.org", "e".repeat(250));
        assert!(CoreEventId::parse(&overlong_event).is_err());
    }

    #[test]
    fn parse_person_or_matrix_uri_matches_ruma_person_at() {
        let cases = [
            "@ana:example.org",
            "  @ana:example.org  ",
            "matrix:u/ana:example.org",
            "matrix:user/ana:example.org",
            "matrix:/u/ana:example.org",
            "matrix:u/ana:example.org/",
            "matrix:///u/ana:example.org",
            "matrix:u/100%:example.org",
            "matrix:u/ana:example.org?action=chat",
            "matrix:u/ana:example.org?via=example.org",
            "matrix:u/ana:example.org?via=bad%20host",
            "matrix:u/ana:example.org?foo=bar",
            "matrix:u/ana:example.org?action=chat&action=join",
            "matrix:u/a%2Fb:example.org",
            "matrix:u/ana:matrix.example.org:8448",
            "matrix:r/room:example.org",
            "matrix:roomid/abc:example.org",
            "matrix://u/ana:example.org",
            "😀😀",
            "ąćęłńó",
            "not-a-user",
            "",
        ];
        for raw in cases {
            let core = parse_person_or_matrix_uri(raw).map(|u| u.as_str().to_owned());
            let ruma = {
                let trimmed = raw.trim();
                if let Ok(u) = RumaUserId::parse(trimmed) {
                    Some(u.as_str().to_owned())
                } else {
                    MatrixUri::parse(trimmed)
                        .ok()
                        .and_then(|uri| match uri.id() {
                            matrix_sdk::ruma::matrix_uri::MatrixId::User(u) => {
                                Some(u.as_str().to_owned())
                            }
                            _ => None,
                        })
                }
            };
            assert_eq!(core, ruma, "mismatch for {raw:?}");
        }
        // Keep MatrixToUri reference sanity check unused-free.
        let _ = MatrixToUri::parse("https://matrix.to/#/@ana:example.org").expect("matrix.to");
    }
}
