//! What the program says once, at its start. A test of its own process, for
//! the side is chosen for all of it.
#![cfg(unix)]

use std::panic::catch_unwind;
use std::path::Path;

use keeper_ports::sealed::{files, install_plain, Closed, Of, Reading, Store};

#[test]
fn a_side_is_installed_once_and_nothing_is_plain_before() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("choices.json"), b"{}").expect("a plain file");
    let read = |folder: &Path| {
        let place = Store::AgentChoices
            .at(folder, "choices.json", Of::Device)
            .expect("a place");
        match files().read(&place) {
            Reading::Open(content) => Ok(content.to_vec()),
            Reading::Absent => panic!("it is there"),
            Reading::Closed(closed) => Err(closed),
        }
    };

    let early = catch_unwind(|| read(dir.path()));
    if cfg!(debug_assertions) {
        assert!(early.is_err(), "a mistake of the program is heard");
    } else {
        assert_eq!(early.ok(), Some(Err(Closed::NotInstalled)));
    }

    install_plain();
    assert_eq!(read(dir.path()), Ok(b"{}".to_vec()));
    // In every build: the start does not go on with two answers.
    assert!(catch_unwind(install_plain).is_err());
    assert_eq!(read(dir.path()), Ok(b"{}".to_vec()));
}
