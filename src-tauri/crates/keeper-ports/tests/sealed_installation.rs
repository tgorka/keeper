//! What the program says once, at its start. A test of its own process, for
//! the side is chosen for all of it.

use std::path::Path;
use std::sync::Arc;

use keeper_ports::sealed::{files, install, AlreadyInstalled, Closed, Of, Plain, Reading, Store};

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

    let early = std::panic::catch_unwind(|| read(dir.path()));
    if cfg!(debug_assertions) {
        assert!(early.is_err(), "a mistake of the program is heard");
    } else {
        assert_eq!(early.ok(), Some(Err(Closed::NotInstalled)));
    }

    assert_eq!(install(Arc::new(Plain)), Ok(()));
    assert_eq!(read(dir.path()), Ok(b"{}".to_vec()));
    assert_eq!(install(Arc::new(Plain)), Err(AlreadyInstalled));
}
