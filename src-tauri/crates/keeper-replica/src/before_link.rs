//! A replica that waits for its host before it first asks its server anything
//! ([`BeforeLink`]). It is open, answers reads, and its gate is shut: no round
//! runs, and no request leaves. It knows nothing of what the host does.
//!
//! The wait always ends. It ends when the host is done or fails, when the host
//! gave no sign for [`SILENT`], and after [`LONGEST`] whatever the host says.
//! What the host did not get to then goes the way it went before there was a
//! host; a replica that never syncs again would be worse for everything in it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_ports::{BeforeLink, Replica, ReplicaError, ReplicaSpec};

use crate::{Command, SyncularReplica, UnitExclusionPolicy};

/// The longest a host may be at one step: a few hundred times what one takes
/// on a slow disk.
const SILENT: Duration = Duration::from_secs(5);
/// The longest it may take over all of them.
const LONGEST: Duration = Duration::from_secs(30);

/// Open `spec`, and have `host` look at what waits before anything leaves.
/// Without a link there is nothing to look at, and without a waiting commit
/// only what the host has itself.
pub(crate) fn open(
    spec: ReplicaSpec,
    policy: Arc<dyn UnitExclusionPolicy>,
    host: &Arc<dyn BeforeLink>,
) -> Result<Arc<dyn Replica>, ReplicaError> {
    open_within(spec, Some(policy), host, SILENT, LONGEST)
}

fn open_within(
    spec: ReplicaSpec,
    policy: Option<Arc<dyn UnitExclusionPolicy>>,
    host: &Arc<dyn BeforeLink>,
    silent: Duration,
    longest: Duration,
) -> Result<Arc<dyn Replica>, ReplicaError> {
    if spec.link.is_none() {
        let replica = SyncularReplica::open_with_policy(spec, None, policy, true)?;
        return Ok(Arc::new(replica));
    }
    let replica = SyncularReplica::open_with_policy(spec.clone(), None, policy, false)?;
    let replica = Arc::new(replica);
    let should_look = if replica.state().outbox > 0 {
        true
    } else {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| host.has_more(&spec))) {
            Ok(more) => more,
            Err(_) => {
                tracing::error!(
                    database = %spec.database,
                    "checking whether to look at what waits failed; the replica is linked without it"
                );
                false
            }
        }
    };
    if should_look {
        let seen: Arc<dyn Replica> = replica.clone();
        wait_for(spec, seen, Arc::clone(host), silent, longest);
    }
    replica.let_go();
    Ok(replica)
}

/// Returns when `host` has looked, or has had its time.
fn wait_for(
    spec: ReplicaSpec,
    replica: Arc<dyn Replica>,
    host: Arc<dyn BeforeLink>,
    silent: Duration,
    longest: Duration,
) {
    let database = spec.database.clone();
    let over = Arc::new(AtomicBool::new(false));
    let (at_work, signs) = mpsc::channel::<()>();
    // Its own thread: one that hangs can be left behind.
    let looking = std::thread::Builder::new().name(format!("look-{database}"));
    let looking = looking.spawn({
        let over = Arc::clone(&over);
        move || {
            let still = || !over.load(Ordering::SeqCst) && at_work.send(()).is_ok();
            host.look(&spec, &replica, &still);
        }
    });
    let looking = match looking {
        Ok(looking) => looking,
        Err(error) => {
            tracing::warn!(%database, %error, "nobody looked at what waits before the replica was linked");
            return;
        }
    };
    let begun = Instant::now();
    loop {
        let left = longest.saturating_sub(begun.elapsed());
        match signs.recv_timeout(left.min(silent)) {
            Ok(()) if !left.is_zero() => {}
            // It returned, or fell.
            Err(RecvTimeoutError::Disconnected) => {
                if looking.join().is_err() {
                    tracing::error!(%database, "the look at what waits failed; the replica is linked without it");
                }
                return;
            }
            Ok(()) | Err(RecvTimeoutError::Timeout) => {
                over.store(true, Ordering::SeqCst);
                let waited_ms = u64::try_from(begun.elapsed().as_millis()).unwrap_or(u64::MAX);
                tracing::error!(%database, waited_ms, "the look at what waits took too long; the replica is linked without it");
                return;
            }
        }
    }
}

impl SyncularReplica {
    /// Open the gate of a replica that waited for its host, unless it was already closed.
    fn let_go(&self) {
        if self.closing.load(Ordering::SeqCst) {
            return;
        }
        self.gate.store(true, Ordering::SeqCst);
        // If `close()` raced with `let_go()`, keep the gate shut.
        if self.closing.load(Ordering::SeqCst) {
            self.gate.store(false, Ordering::SeqCst);
            return;
        }
        // The owner sleeps until a command while its gate is shut.
        let _ = self.commands.send(Command::Wake);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    use keeper_ports::LinkState;
    use serde_json::json;

    use super::*;
    use crate::tests::linked;

    /// A server that counts who connects, and hangs up on them.
    fn counting() -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let port = listener.local_addr().expect("an address").port();
        let count = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&count);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                counted.fetch_add(1, Ordering::SeqCst);
                let _ = (&stream).read(&mut [0; 64]);
            }
        });
        (port, count)
    }

    /// The spec of a replica in `dir`, with or without a commit waiting in it.
    fn left(dir: &std::path::Path, port: u16, waits: bool) -> ReplicaSpec {
        let spec = linked(dir, port);
        if waits {
            let away = ReplicaSpec {
                link: None,
                ..spec.clone()
            };
            let replica = SyncularReplica::open(away).expect("opens");
            let serde_json::Value::Object(values) = json!({
                "id": "ana/nixie", "person_actor": "ana", "agent_actor": "nixie",
                "default_client": "nixie.electra", "fallback": "[]", "updated_at_ms": 1,
                "author_actor": "ana", "author_client": "ana.dev",
            }) else {
                unreachable!("a literal object");
            };
            replica
                .mutate(vec![keeper_ports::RowOp::Upsert {
                    table: "instance_prefs".to_owned(),
                    values,
                    base_version: None,
                }])
                .expect("commits");
            replica.close();
            replica.join();
        }
        spec
    }

    type Looks = dyn Fn(&Arc<dyn Replica>, &dyn Fn() -> bool) + Send + Sync;
    struct Host(Box<Looks>, AtomicUsize);

    impl Host {
        fn new(
            look: impl Fn(&Arc<dyn Replica>, &dyn Fn() -> bool) + Send + Sync + 'static,
        ) -> Arc<Self> {
            Arc::new(Self(Box::new(look), AtomicUsize::new(0)))
        }
    }

    impl BeforeLink for Host {
        fn look(&self, _: &ReplicaSpec, replica: &Arc<dyn Replica>, still: &dyn Fn() -> bool) {
            self.1.fetch_add(1, Ordering::SeqCst);
            (self.0)(replica, still);
        }
    }

    const SHORT: Duration = Duration::from_millis(300);

    fn opened(spec: ReplicaSpec, host: &Arc<Host>, longest: Duration) -> Arc<dyn Replica> {
        let host = Arc::clone(host) as Arc<dyn BeforeLink>;
        open_within(spec, None, &host, SHORT, longest).expect("opens")
    }

    fn asks(count: &AtomicUsize) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while count.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "it never asked its server");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// While the host looks, reads are answered and nobody connects, also when a round is asked
    /// for. Once it is done the replica syncs by itself.
    #[test]
    fn nothing_leaves_while_the_host_looks() {
        let (port, count) = counting();
        let dir = tempfile::tempdir().expect("dir");
        let seen = Arc::clone(&count);
        let host = Host::new(move |replica, still| {
            assert!(still());
            let waiting = replica.row_writes("instance_prefs", "ana/nixie", None);
            assert_eq!(waiting.expect("reads").pending.len(), 1);
            replica.sync_now();
            std::thread::sleep(SHORT / 2);
            assert_eq!(seen.load(Ordering::SeqCst), 0, "it asked its server");
            assert!(replica.arrears().asking, "no round has ended yet");
            assert_eq!(
                replica.state().link,
                LinkState::Connecting,
                "pre-link hold never publishes terminal Closed"
            );
            assert!(still());
        });
        let replica = opened(left(dir.path(), port, true), &host, LONGEST);
        assert_eq!(host.1.load(Ordering::SeqCst), 1);
        assert_ne!(replica.state().link, LinkState::Closed);
        asks(&count);
        assert_eq!(replica.state().outbox, 1, "what waits still waits");
        assert_ne!(replica.state().link, LinkState::Closed);
    }

    /// A host whose `has_more` panics does not prevent `let_go()` or fail `open()`.
    #[test]
    fn a_host_that_falls_in_has_more_still_links_the_replica() {
        struct Falls;
        impl BeforeLink for Falls {
            fn has_more(&self, _: &ReplicaSpec) -> bool {
                panic!("on purpose");
            }
            fn look(&self, _: &ReplicaSpec, _: &Arc<dyn Replica>, _: &dyn Fn() -> bool) {}
        }
        let (port, count) = counting();
        let dir = tempfile::tempdir().expect("dir");
        let spec = left(dir.path(), port, false);
        let host: Arc<dyn BeforeLink> = Arc::new(Falls);
        let replica = open_within(spec, None, &host, SHORT, LONGEST).expect("opens");
        assert_eq!(replica.state().outbox, 0);
        asks(&count);
    }

    /// If the replica is closed during the pre-link look, `let_go()` keeps its gate shut.
    #[test]
    fn a_replica_closed_while_looking_stays_closed() {
        let (port, count) = counting();
        let dir = tempfile::tempdir().expect("dir");
        let host = Host::new(move |replica, still| {
            assert!(still());
            replica.close();
        });
        let replica = opened(left(dir.path(), port, true), &host, LONGEST);
        assert!(replica.join());
        assert_eq!(replica.state().link, LinkState::Closed);
        std::thread::sleep(SHORT);
        assert_eq!(
            count.load(Ordering::SeqCst),
            0,
            "a closed replica never contacts its server after let_go"
        );
    }

    /// A host that falls, that hangs, or that never comes to an end holds nobody up for good.
    #[test]
    fn a_host_that_does_not_end_is_left_behind() {
        let (until, never) = mpsc::channel::<()>();
        let never = std::sync::Mutex::new(never);
        let hosts = [
            ("falls", Host::new(|_, _| panic!("on purpose"))),
            (
                "hangs",
                Host::new(move |_, still| {
                    assert!(still());
                    let _ = never.lock().expect("waits").recv();
                    assert!(!still(), "nobody waits for it any more");
                }),
            ),
            (
                "goes round",
                Host::new(|_, still| {
                    while still() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }),
            ),
        ];
        for (what, host) in hosts {
            let (port, count) = counting();
            let dir = tempfile::tempdir().expect("dir");
            let spec = left(dir.path(), port, true);
            let begun = Instant::now();
            let replica = opened(spec, &host, SHORT * 3);
            assert!(
                begun.elapsed() < SHORT * 20,
                "{what}: {:?}",
                begun.elapsed()
            );
            asks(&count);
            assert_eq!(replica.state().outbox, 1, "{what}");
        }
        drop(until);
    }

    /// Slow is not silent: as long as it is at work it is waited for.
    #[test]
    fn a_slow_host_is_waited_for() {
        let (port, count) = counting();
        let dir = tempfile::tempdir().expect("dir");
        let seen = Arc::clone(&count);
        let done = Arc::new(AtomicBool::new(false));
        let ended = Arc::clone(&done);
        let host = Host::new(move |_, still| {
            for _ in 0..8 {
                assert!(still());
                std::thread::sleep(SHORT / 3);
            }
            assert_eq!(seen.load(Ordering::SeqCst), 0, "it asked its server");
            ended.store(true, Ordering::SeqCst);
        });
        let _replica = opened(left(dir.path(), port, true), &host, LONGEST);
        assert!(done.load(Ordering::SeqCst), "it was not waited for");
        asks(&count);
    }

    /// Nothing waits, and the host has something of its own to look at: it does so before anybody
    /// connects.
    #[test]
    fn a_host_with_something_of_its_own_looks_where_nothing_waits() {
        struct Own(Arc<AtomicUsize>, AtomicBool);
        impl BeforeLink for Own {
            fn has_more(&self, _: &ReplicaSpec) -> bool {
                true
            }
            fn look(&self, _: &ReplicaSpec, _: &Arc<dyn Replica>, still: &dyn Fn() -> bool) {
                assert!(still());
                std::thread::sleep(SHORT / 2);
                assert_eq!(self.0.load(Ordering::SeqCst), 0, "it asked its server");
                self.1.store(true, Ordering::SeqCst);
            }
        }
        let (port, count) = counting();
        let own = Arc::new(Own(Arc::clone(&count), AtomicBool::new(false)));
        let host = Arc::clone(&own) as Arc<dyn BeforeLink>;
        let dir = tempfile::tempdir().expect("dir");
        let spec = left(dir.path(), port, false);
        let replica = open_within(spec, None, &host, SHORT, LONGEST).expect("opens");
        assert_eq!(replica.state().outbox, 0);
        assert!(own.1.load(Ordering::SeqCst), "it looked");
        asks(&count);
    }

    /// Nothing waits, or nothing can leave: nobody has to look.
    #[test]
    fn nobody_looks_where_nothing_waits() {
        let host = Host::new(|_, _| {});
        let (port, count) = counting();
        let dir = tempfile::tempdir().expect("dir");
        let _idle = opened(left(dir.path(), port, false), &host, LONGEST);
        asks(&count);
        let away = tempfile::tempdir().expect("dir");
        let spec = ReplicaSpec {
            link: None,
            ..left(away.path(), port, true)
        };
        let local = opened(spec, &host, LONGEST);
        assert_eq!(local.state().link, LinkState::Local);
        assert_eq!(host.1.load(Ordering::SeqCst), 0);
    }
}
