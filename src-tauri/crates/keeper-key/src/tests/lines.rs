//! What is said on the line, and what is not understood.

use keeper_vault::{BootNs, KeyName, Purpose, RootInHand};
use static_assertions::assert_not_impl_any;
use std::fmt::{Debug, Display};

use super::Device;
use crate::holder::{Reason, Refusal, State};
use crate::line::{read, Answer, Ask, Frame, Hello, Role, Tell, Told};

assert_not_impl_any!(Ask: Clone, Debug, Display);
assert_not_impl_any!(Tell: Clone, Debug, Display);
assert_not_impl_any!(Told: Clone, Debug, Display);
assert_not_impl_any!(Answer: Clone, Debug, Display);
assert_not_impl_any!(crate::Holder: Clone, Debug, Display);

async fn taken(frame: &Frame) -> (u8, Frame) {
    let mut from = frame.as_slice();
    let read = read(&mut from).await.unwrap().unwrap();
    assert!(from.is_empty());
    read
}

async fn asked(ask: &Ask) -> Option<Ask> {
    let (kind, body) = taken(&ask.frame()).await;
    Ask::read(kind, body)
}

async fn told(tell: &Tell) -> Told {
    let (kind, body) = taken(&tell.frame()).await;
    Told::read(kind, body).unwrap()
}

#[tokio::test]
async fn what_keeperd_asks_arrives_as_it_was_meant() {
    let names = [
        KeyName::Database,
        KeyName::Sealing(Purpose::State),
        KeyName::Sealing(Purpose::CutDrives),
        KeyName::Journal,
        KeyName::SqlcipherSalt("wire/state.db".into()),
    ];
    for name in names {
        let Some(Ask::Key(read)) = asked(&Ask::Key(name.clone())).await else {
            panic!("{name:?}");
        };
        assert_eq!(read, name);
    }
    for reason in [Reason::ByHand, Reason::CutOff] {
        let read = asked(&Ask::Lock(reason)).await;
        assert!(matches!(read, Some(Ask::Lock(said)) if said == reason));
    }
    assert!(matches!(asked(&Ask::Answered).await, Some(Ask::Answered)));
    assert!(matches!(asked(&Ask::AtWork).await, Some(Ask::AtWork)));
    assert!(matches!(asked(&Ask::Settled).await, Some(Ask::Settled)));
    assert!(matches!(asked(&Ask::Closed).await, Some(Ask::Closed)));
    let Some(Ask::FlushCiphertext(path)) =
        asked(&Ask::FlushCiphertext("drive/sub/long.md".into())).await
    else {
        panic!("flush ciphertext");
    };
    assert_eq!(path, "drive/sub/long.md");
    assert!(matches!(
        asked(&Ask::UncleanOrphans).await,
        Some(Ask::UncleanOrphans)
    ));
    let root = RootInHand::take(&mut [7; 32]);
    let Some(Ask::Open(read)) = asked(&Ask::Open(root)).await else {
        panic!("a root");
    };
    assert_eq!(read.expose(), &[7; 32]);
}

/// The holder finds these itself, and keeps the pair's key.
#[tokio::test]
async fn keeperd_cannot_ask_for_what_is_not_its_own() {
    for reason in [
        Reason::Deadline,
        Reason::Logout,
        Reason::FolderLost,
        Reason::Stopped,
    ] {
        assert!(asked(&Ask::Lock(reason)).await.is_none(), "{reason:?}");
    }
    let pair = Ask::Key(KeyName::Sealing(Purpose::Pair));
    assert!(asked(&pair).await.is_none());
}

#[tokio::test]
async fn what_stands_and_what_is_answered_arrives_as_it_was_meant() {
    let until = BootNs(1 << 40);
    let reasons = [
        Reason::Deadline,
        Reason::ByHand,
        Reason::CutOff,
        Reason::Logout,
        Reason::FolderLost,
        Reason::Stopped,
    ];
    let mut states = vec![State::Locked, State::Open { deadline: until }];
    for reason in reasons {
        states.push(State::Closing { reason, until });
        states.push(State::Shutting { reason });
    }
    for state in states {
        let read = told(&Tell::State(state)).await;
        assert!(
            matches!(read, Told::State(read) if read == state),
            "{state:?}"
        );
    }
    let done = told(&Tell::Done).await;
    assert!(matches!(done, Told::Answer(Answer::Done)));
    for refusal in [
        Refusal::Locked,
        Refusal::Shutting,
        Refusal::NeedsKey,
        Refusal::KeyRefused,
        Refusal::Envelope,
        Refusal::NoSession,
        Refusal::NotUnderstood,
        Refusal::BareFolderNotEmpty,
        Refusal::BareFolderDamaged,
        Refusal::FolderOlder,
        Refusal::DirectoryOlder,
        Refusal::OtherPair,
        Refusal::PairDamaged,
        Refusal::GocryptfsTooOld,
        Refusal::FolderMount,
    ] {
        let read = told(&Tell::Refused(refusal)).await;
        assert!(matches!(read, Told::Answer(Answer::Refused(read)) if read == refusal));
    }
    let orphans = told(&Tell::Orphans(vec!["drive-a".into(), "*".into()])).await;
    assert!(matches!(orphans, Told::Answer(Answer::Orphans(list)) if list == ["drive-a", "*"]));

    // Minor #13: an oversized orphan drive list (> 8 KiB) collapses safely to
    // `["*"]` instead of producing an unreadable frame.
    let many: Vec<String> = (0..500)
        .map(|i| format!("very-long-drive-name-{i:04}"))
        .collect();
    let collapsed = told(&Tell::Orphans(many)).await;
    assert!(
        matches!(collapsed, Told::Answer(Answer::Orphans(list)) if list == ["*"]),
        "oversized orphan list must collapse to [\"*\"]"
    );

    let vault = Device::new().unlock();
    let name = KeyName::Sealing(Purpose::Queue);
    let key = vault.single(&name).unwrap();
    let expected = *key.expose();
    let Told::Answer(answer) = told(&Tell::Key(key)).await else {
        panic!("a key");
    };
    let key = answer.key(name.clone()).unwrap();
    assert_eq!((key.expose(), key.name()), (&expected, &name));
    assert_eq!(key.header(), vault.header());
}

/// Bytes nobody sends: refused or the end of the line, never a guess.
#[tokio::test]
async fn what_nobody_says_is_not_understood() {
    let frames: [(u8, &[u8]); 16] = [
        (1, &[]),
        (1, &[1, 0]),
        (1, &[2]),
        (1, b"\x02nothing"),
        (1, &[9]),
        (1, &[4, 0xff]),
        (2, &[0]),
        (3, &[]),
        (3, &[9]),
        (6, &[0; 31]),
        (6, &[0; 33]),
        (7, &[0]),
        (8, &[]),
        (8, b"a\0b"),
        (9, &[0]),
        (10, &[]),
    ];
    for (kind, body) in frames {
        let read = Ask::read(kind, Frame::new(body.to_vec()));
        assert!(read.is_none(), "{kind} {body:?}");
    }
    let frames: [(u8, &[u8]); 11] = [
        (16, &[1, 0]),
        (16, &[1, 1, 0, 0, 0, 0, 0, 0, 0, 0]),
        (16, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
        (16, &[3, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
        (16, &[5, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        (18, &[0]),
        (19, &[0]),
        (19, &[]),
        (20, &[]),
        (20, &[0, 0, 0, 1]),
        (21, &[]),
    ];
    for (kind, body) in frames {
        let read = Told::read(kind, Frame::new(body.to_vec()));
        assert!(read.is_err(), "{kind} {body:?}");
    }
    let short = Answer::Key(Frame::new(vec![0; 77]));
    assert!(short.key(KeyName::Database).is_err());
}

/// The length is looked at before any memory is taken for it.
#[tokio::test]
async fn a_frame_that_is_too_long_or_cut_ends_the_line() {
    for head in [[0, 0, 0x20, 1, 1], [0xff, 0xff, 0xff, 0xff, 1]] {
        let error = read(&mut head.as_slice()).await.unwrap_err();
        // Not that it ended too early: that would be found out after.
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
    let whole = Ask::Lock(Reason::ByHand).frame();
    for cut in 1..whole.len() {
        let mut from = &whole[..cut];
        assert!(read(&mut from).await.is_err(), "{cut}");
    }
    let mut nothing: &[u8] = &[];
    assert!(read(&mut nothing).await.unwrap().is_none());
}

fn speaks(lines: std::ops::RangeInclusive<u16>) -> Hello {
    let hello = Hello::new(Role::Keeperd, "a build");
    Hello { lines, ..hello }
}

#[tokio::test]
async fn both_speak_the_highest_line_that_both_know() {
    let ours = speaks(2..=5);
    for (theirs, common) in [
        (speaks(5..=9), Some(5)),
        (speaks(1..=2), Some(2)),
        (speaks(3..=4), Some(4)),
        (speaks(1..=9), Some(5)),
        (speaks(1..=1), None),
        (speaks(6..=9), None),
    ] {
        assert_eq!(ours.common(&theirs), common, "{theirs:?}");
        assert_eq!(theirs.common(&ours), common, "{theirs:?}");
    }
}

/// The form of a hello never changes, or two versions could not even part.
#[tokio::test]
async fn a_hello_is_written_as_it_always_was() {
    let hello = speaks(1..=3);
    let written = hello.frame();
    let expected = b"\0\0\0\x10\0KKEY\0\x01\0\x03\x01a build";
    assert_eq!(written.as_slice(), expected);
    let read = Hello::read(&mut written.as_slice()).await.unwrap();
    assert_eq!(read, hello);

    let long = Hello::new(Role::Holder, &"ż".repeat(100));
    assert_eq!(long.build, "ż".repeat(32));

    let mut others = vec![b"GET / HTTP/1.1\r\n\r\n".to_vec(), Vec::new()];
    for (at, byte) in [(4, 1), (5, b'X'), (13, 4), (14, b'\n')] {
        let mut turned = expected.to_vec();
        turned[at] = byte;
        others.push(turned);
    }
    for other in others {
        let read = Hello::read(&mut other.as_slice()).await;
        assert!(read.is_err(), "{other:?}");
    }
}
