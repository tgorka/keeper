//! What the loopback homeserver answers that no story's own test proves yet: an
//! upload, which a thread's attachment stands on (Companion E05 S3), and one
//! person refused where another is invited (S4).

use super::homeserver::{room_state, sync, Homeserver, Person, BEN, ME};
use crate::media::MediaVariant;
use crate::timeline::Shows;
use keeper_core::vm::TimelineItemVm;

const ACCOUNT: &str = "acct";
const ROOM: &str = "!r:h";
const CY: &str = "@cy:h";

async fn room() -> (Homeserver, Person) {
    let server = Homeserver::new();
    let first = sync(1, ROOM, room_state(ME), Vec::new(), false);
    let (person, _client) = Person::with_rooms(&server, ACCOUNT, first).await;
    (server, person)
}

/// A file is uploaded, the message names what the server called it, and the
/// server gives the same bytes back under that name.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_upload_is_answered_and_kept() {
    let (server, person) = room().await;
    let view = person.open(ACCOUNT, ROOM, Shows::Room).await;
    person
        .manager
        .send_attachment_bytes(
            &person.platform(),
            ACCOUNT,
            ROOM,
            view.id,
            b"the plan".to_vec(),
            "plan.png",
            "image/png",
            None,
            None,
        )
        .await
        .expect("queued");
    let uploads = server.until_asked("/media/v3/upload", 1).await;
    assert_eq!(uploads[0].body, "the plan");
    let sent = server.until_asked("/send/m.room.message/", 1).await;
    let content = sent[0].json();
    let name = content["url"]
        .as_str()
        .and_then(|url| url.strip_prefix("mxc://h/"));
    assert_eq!(
        server.uploaded(name.expect("a name of the server's")),
        "the plan"
    );

    let drawn = |item: &TimelineItemVm| match item {
        TimelineItemVm::Message { key, media, .. } => media.is_some().then(|| key.clone()),
        _ => None,
    };
    view.drawn
        .until("the picture", |shown| {
            shown.items().iter().any(|item| drawn(item).is_some())
        })
        .await;
    let key = view.drawn.items().iter().find_map(drawn).expect("drawn");
    let got = person
        .manager
        .fetch_media(ACCOUNT, ROOM, view.id, &key, MediaVariant::Full)
        .await
        .expect("the picture");
    assert_eq!(got.bytes, b"the plan");
}

/// The server refuses one person and invites another, says why, and takes the
/// first once it is told to; who was refused is in no room.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_person_is_refused_where_another_is_invited() {
    let (server, person) = room().await;
    let invite = |user: &'static str| person.manager.room_invite(ACCOUNT, ROOM, user);
    server.refuse_invite(CY, 403, "M_FORBIDDEN", "cy may not be asked");
    invite(BEN).await.expect("ben is invited");
    let why = invite(CY).await.expect_err("cy is refused").to_string();
    assert!(why.contains("cy may not be asked"), "{why}");
    assert_eq!(server.membership(ROOM, BEN).as_deref(), Some("invite"));
    assert_eq!(server.membership(ROOM, CY), None);
    server.allow_invite(CY);
    invite(CY).await.expect("cy is invited");
    assert_eq!(server.membership(ROOM, CY).as_deref(), Some("invite"));
}

/// A span made of a function takes down every argument it has, and stands in each
/// line written under it: an account's began with the notification settings, and the
/// id of the chat that is open among them. So each names the few it wants.
#[test]
fn no_span_takes_down_every_argument() {
    let mut sources = crate::testing::sources();
    for sibling in [
        "keeper-core",
        "keeper-notes",
        "keeper-agents",
        "keeper-recordings",
        "keeper-sessions",
        "keeper-hq-client",
        "keeper-oidc",
        "keeper-telemetry",
        "keeper-document",
        "keeper-recorder",
    ] {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../{sibling}/src"));
        assert!(dir.is_dir(), "expected {}", dir.display());
        sources.extend(crate::testing::sources_in(&dir, sibling));
    }
    let mut spans = 0;
    for (name, code) in sources {
        for attribute in code.split("tracing::instrument").skip(1) {
            spans += 1;
            let given = attribute.split(']').next().unwrap_or_default();
            assert!(given.starts_with("(skip_all"), "{name}: instrument{given}");
        }
    }
    assert!(spans > 0, "the scan still finds them");
}

/// A span writes its fields into every line logged below it: none of an account's
/// carries which room, so a line about anything else does not say it either.
#[test]
fn no_span_of_an_account_names_a_room() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![src.join("account.rs")];
    for entry in std::fs::read_dir(src.join("account")).expect("the account's files") {
        let path = entry.expect("a file").path();
        files.extend(
            path.extension()
                .is_some_and(|end| end == "rs")
                .then_some(path),
        );
    }
    let mut spans = 0;
    for file in files {
        let source = std::fs::read_to_string(&file).expect("read");
        for (at, _) in source.match_indices("span!(") {
            let fields = &source[at..];
            let fields = &fields[..fields.find(')').unwrap_or(fields.len())];
            let names_one = fields.contains("room_id") || fields.contains("room =");
            assert!(!names_one, "{}: {fields}", file.display());
            spans += 1;
        }
    }
    assert!(spans > 5, "the scan found the spans");
}
