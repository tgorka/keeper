//! The key's own socket (D-118, AD-12): one holder for each data directory, in
//! the folder of `wire.sock` and apart from it.
#![cfg(target_os = "linux")]

use std::os::unix::fs::MetadataExt as _;
use std::time::Duration;

use keeper_wire::{KeySocket, KeySocketError};
use keeper_wire_api::place::{check_for_key_dial, key_socket_path, PlaceError};
use keeper_wire_api::{DataLock, LockError};
use tokio::io::AsyncReadExt as _;
use tokio::net::UnixStream;
use tokio::time::timeout;

use super::common::data_dir;

#[tokio::test]
async fn it_is_this_users_alone_and_goes_with_its_holder() {
    let dir = data_dir();
    // keeperd holds its own lock meanwhile, and that is no hindrance.
    let _keeperd = DataLock::acquire(dir.path(), "keeperd").unwrap();
    let socket = KeySocket::bind(dir.path(), "a test").unwrap();
    let path = key_socket_path(dir.path());
    assert_eq!(socket.socket(), path);
    assert_eq!(check_for_key_dial(dir.path()).unwrap(), path);
    let mode = |path: &std::path::Path| std::fs::symlink_metadata(path).unwrap().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);

    let mut dialled = UnixStream::connect(&path).await.unwrap();
    drop(socket.accept().await);
    let end = dialled.read(&mut [0; 1]).await.unwrap();
    assert_eq!(end, 0);

    drop(socket);
    assert!(!path.exists());
}

#[tokio::test]
async fn two_never_hold_one_directory() {
    let dir = data_dir();
    let first = KeySocket::bind(dir.path(), "the first").unwrap();
    let Err(KeySocketError::Lock(LockError::Held { holder, .. })) =
        KeySocket::bind(dir.path(), "the second")
    else {
        panic!("the second is refused");
    };
    assert_eq!(holder, "the first");
    // The first one's socket still answers.
    let path = key_socket_path(dir.path());
    let dialled = UnixStream::connect(&path).await.unwrap();
    let within = Duration::from_secs(5);
    timeout(within, first.accept()).await.unwrap();
    drop(dialled);
}

/// A holder that was killed leaves its socket, and the next one takes its place.
/// Anything else that lies there stays.
#[tokio::test]
async fn it_clears_a_dead_holders_socket_and_nothing_else() {
    let dir = data_dir();
    let path = key_socket_path(dir.path());
    std::fs::create_dir(path.parent().unwrap()).unwrap();
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    assert!(path.exists());
    drop(KeySocket::bind(dir.path(), "a test").unwrap());

    std::fs::write(&path, "somebody's file").unwrap();
    let refused = KeySocket::bind(dir.path(), "a test");
    assert!(matches!(
        refused,
        Err(KeySocketError::Place(PlaceError::PathOccupied { .. }))
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "somebody's file");
}
