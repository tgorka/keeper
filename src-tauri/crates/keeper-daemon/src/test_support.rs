//! What keeperd's tests, and keeper's window's daemon-mode tests (feature
//! `test-support`), build a keeperd from: a device paired as `ana` on an
//! agents server, an `Hq` holding `tgdrive` (its replica seeded), a
//! discovery that links it, and keeperd started over it in daemon mode
//! with the wire on.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::missing_panics_doc)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_core::error::CoreError;
use keeper_core::hq::Hq;
use keeper_core::platform::Platform;
use keeper_wire_api::DataLock;
use serde_json::json;

use crate::daemon_hq::DaemonHq;
use crate::headless::Headless;
use crate::state::StateStore;

/// A device paired as `ana` on `server`: its one keychain item.
pub struct Paired {
    pub dir: PathBuf,
    pub key: String,
    pub item: String,
}

impl Platform for Paired {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        Ok(self.dir.clone())
    }
    fn keychain_set(&self, _: &str, _: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
        Ok((key == self.key).then(|| self.item.clone()))
    }
    fn keychain_delete(&self, _: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn open_url(&self, _: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn notify(&self, _: &str, _: &str, _: &keeper_core::vm::NotifyTarget) -> Result<(), CoreError> {
        Ok(())
    }
    fn sidecar_path(&self, _: &str) -> Result<PathBuf, CoreError> {
        Err(CoreError::Unsupported("no sidecars".to_owned()))
    }
    fn exclude_from_backup(&self, _: &Path) -> Result<(), CoreError> {
        Ok(())
    }
    fn set_badge_count(&self, _: Option<u32>) -> Result<(), CoreError> {
        Ok(())
    }
}

/// [`holding_tgdrive_seeded`] over `routes` (a discovery that links
/// `tgdrive`, so `keeper-files` opens it).
pub async fn holding_tgdrive_routed(
    data_dir: &Path,
    seed: impl FnOnce(&Path),
    routes: Arc<dyn keeper_core::hq::routes::Routes>,
) -> Arc<Hq> {
    let opener = Arc::new(keeper_replica::SyncularOpener);
    holding_tgdrive_opened(data_dir, seed, routes, opener).await
}

/// [`holding_tgdrive_routed`], its replicas opened by `opener`.
pub async fn holding_tgdrive_opened(
    data_dir: &Path,
    seed: impl FnOnce(&Path),
    routes: Arc<dyn keeper_core::hq::routes::Routes>,
    opener: Arc<dyn keeper_ports::Opener>,
) -> Arc<Hq> {
    use keeper_ports::Replica as _;
    let server = keeper_ports::server::ServerUrl::parse(TEST_SERVER)
        .expect("url")
        .expect("an address");
    keeper_core::registry::set_agents_server_url(data_dir, Some(&server)).expect("server");
    let path = keeper_core::hq::databases::replica(data_dir, &server, "tgdrive", "ana");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    let replica = keeper_replica::SyncularReplica::open(keeper_ports::ReplicaSpec {
        database: "tgdrive".to_owned(),
        path,
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("opens");
    replica.close();
    replica.join();
    seed(&keeper_core::hq::databases::replica(
        data_dir, &server, "tgdrive", "ana",
    ));
    let device = Paired {
        dir: data_dir.to_path_buf(),
        key: format!("agents-server/{}", server.as_str()),
        item: json!({"token": "keeper-test", "actorId": "ana", "clientId": "dev1", "name": "x"})
            .to_string(),
    };
    let hq = Hq::new(
        Arc::new(device),
        opener,
        routes,
        Arc::new(keeper_core::hq::signin::NoAccount),
        "keeper on test".to_owned(),
        || keeper_core::hq::DeviceHosts::same("test"),
    );
    hq.start().await.expect("starts");
    let deadline = Instant::now() + Duration::from_secs(10);
    while hq.sources().is_empty() {
        assert!(Instant::now() < deadline, "tgdrive's replica did not open");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    hq
}

/// The agents server the test `Hq` is paired with: nothing answers there.
pub const TEST_SERVER: &str = "http://127.0.0.1:9";

/// keeperd in daemon mode over `hq` in `dir`, the wire on and `tgdrive`
/// listed (and `extra` stored), once its inner core bound the `Hq`'s
/// domains.
pub async fn keeperd_over(dir: &Path, hq: Arc<Hq>, extra: &[(&str, &str)]) -> Headless {
    let server = keeper_core::registry::get_agents_server_url(dir)
        .expect("reads")
        .expect("a server");
    let lock = Arc::new(DataLock::acquire(dir, "keeperd test").expect("the lock"));
    let listed = json!([{"server": server, "domain": "tgdrive"}]).to_string();
    let store = StateStore::open(&lock).expect("the store");
    let mut values: Vec<(&str, String)> = vec![
        ("daemon.mode", "daemon".to_owned()),
        ("wire.enabled", "1".to_owned()),
        ("wire.domains", listed),
    ];
    values.extend(extra.iter().map(|(k, v)| (*k, (*v).to_owned())));
    store.set_many(&values).expect("seeded");
    drop(store);
    let headless = Headless::start_holding(
        lock,
        keeper_wire::Limits::default(),
        DaemonHq::started(hq, dir),
    )
    .expect("keeperd starts");
    assert!(
        headless.inner().bound(Duration::from_secs(10)).await,
        "the inner core bound the Hq's domains"
    );
    headless
}

/// keeperd in daemon mode in `dir` (owner-only), holding `tgdrive` linked
/// by [`Discovers`], its replica seeded by `seed`; answers once keeper-files
/// can open `tgdrive`.
pub async fn keeperd_holding_linked(
    dir: &Path,
    seed: impl FnOnce(&Path),
    discovers: Arc<Discovers>,
) -> Headless {
    let hq = holding_tgdrive_routed(dir, seed, discovers).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while hq.domain_link("tgdrive").is_none() {
        assert!(Instant::now() < deadline, "keeperd did not link tgdrive");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    keeperd_over(dir, hq, &[]).await
}

/// `tgdrive`'s replica (at `path`) as if its files had synced: one drive
/// `tg` whose root holds `notes/a.md` (in the manifest, not on this
/// device).
pub fn seed_a_drive(path: &Path) {
    let conn = rusqlite::Connection::open(path).expect("the replica");
    conn.execute(
        "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
         author_client, _syncular_version) VALUES ('tgdrive', 'tgdrive', '1', 'e1', 'd1', \
         '[{\"name\":\"tg\",\"root_id\":\"root1\"}]', 'ana', 'dev1', 1)",
        [],
    )
    .expect("the head");
    // (id, parent, name, kind, content id, size)
    let entries = [
        ("root1", "root1", "tg", "dir", None::<&str>, None::<i64>),
        ("dir1", "root1", "notes", "dir", None, None),
        ("file1", "dir1", "a.md", "file", Some("c1"), Some(3)),
    ];
    for (id, parent, name, kind, content, size) in entries {
        conn.execute(
            "INSERT INTO files_entries (id, domain, drive_key, parent_id, name, name_fold, kind, \
             content_id, size, media_type, mtime_ms, mode, revision, lifecycle, \
             created_event_id, updated_event_id, updated_seq, author_actor, author_client, \
             _syncular_version) \
             VALUES (?1, 'tgdrive', 'tgdrive/tg', ?2, ?3, ?3, ?4, ?5, ?6, NULL, 1, 'normal', \
             'r1', 'live', 'e1', 'e1', '1', 'ana', 'dev1', 1)",
            rusqlite::params![id, parent, name, kind, content, size],
        )
        .expect("an entry");
    }
}

/// [`seed_a_drive`], its drive holding `settings/tgdrive-card.toml` too.
pub fn seed_a_settings_file(path: &Path) {
    seed_a_drive(path);
    let conn = rusqlite::Connection::open(path).expect("the replica");
    for (id, parent, name, kind) in [
        ("dir2", "root1", "settings", "dir"),
        ("card1", "dir2", "tgdrive-card.toml", "file"),
    ] {
        conn.execute(
            "INSERT INTO files_entries (id, domain, drive_key, parent_id, name, name_fold, kind, \
             content_id, size, media_type, mtime_ms, mode, revision, lifecycle, \
             created_event_id, updated_event_id, updated_seq, author_actor, author_client, \
             _syncular_version) \
             VALUES (?1, 'tgdrive', 'tgdrive/tg', ?2, ?3, ?3, ?4, \
             CASE ?4 WHEN 'file' THEN 'c1' END, CASE ?4 WHEN 'file' THEN 3 END, NULL, 1, \
             'normal', 'r1', 'live', 'e1', 'e1', '1', 'ana', 'dev1', 1)",
            rusqlite::params![id, parent, name, kind],
        )
        .expect("an entry");
    }
}

/// An agents server whose discovery opens `tgdrive` (so keeperd links it
/// and `keeper-files` opens it) with the `files_writes` it is set to
/// (`open` at first; keeper asks again every 30 s), its card delegated to the
/// person; every other route is unreachable.
pub struct Discovers {
    writes: std::sync::Mutex<&'static str>,
    /// The person's actor, this device's client and the domain it opens.
    opens: [String; 3],
    removed: std::sync::atomic::AtomicBool,
}

impl Discovers {
    /// Discovery saying `files_writes: open`.
    #[must_use]
    pub fn open() -> Arc<Self> {
        Self::opening("ana", "dev1", "tgdrive")
    }

    /// [`Self::open`] for `actor`'s device `client`, opening `domain`.
    #[must_use]
    pub fn opening(actor: &str, client: &str, domain: &str) -> Arc<Self> {
        Arc::new(Self {
            writes: std::sync::Mutex::new("open"),
            opens: [actor, client, domain].map(str::to_owned),
            removed: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// From the next discovery on, the server no longer knows this device.
    pub fn remove(&self) {
        self.removed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// From the next discovery on, `files_writes` is `writes`.
    pub fn set_writes(&self, writes: &'static str) {
        *self
            .writes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = writes;
    }
}

mod discovers {
    use keeper_core::hq::pairing::PairingCode;
    use keeper_core::hq::push::{PushTarget, PushedItem};
    use keeper_core::hq::routes::{
        Answer, Attested, AuthConfig, Discovery, Enrolled, Enrolment, Issued, Redeemed, RouteError,
        Routes,
    };
    use keeper_ports::server::ServerUrl;

    fn unreachable<'a, T: Send + 'a>() -> Answer<'a, T> {
        Box::pin(async { Err(RouteError::Unreachable("a test".to_owned())) })
    }

    impl Routes for super::Discovers {
        fn discover<'a>(&'a self, _: &'a ServerUrl, _: &'a str) -> Answer<'a, Discovery> {
            let writes = *self
                .writes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let [actor_id, client_id, domain] = self.opens.clone();
            let entry = serde_json::from_value(serde_json::json!({
                "name": domain, "mount": format!("/{domain}"), "kind": "personal",
                "display_name": domain, "files_writes": writes,
                "delegated_keys": ["drive/card.toml"]
            }))
            .expect("an entry");
            let removed = self.removed.load(std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                if removed {
                    return Err(RouteError::Unauthorized);
                }
                Ok(Discovery {
                    actor_id,
                    client_id,
                    databases: vec![domain],
                    entries: vec![entry],
                })
            })
        }
        fn redeem<'a>(
            &'a self,
            _: &'a ServerUrl,
            _: &'a PairingCode,
            _: &'a str,
            _: &'a str,
        ) -> Answer<'a, Redeemed> {
            unreachable()
        }
        fn start<'a>(&'a self, _: &'a ServerUrl, _: &'a str) -> Answer<'a, Issued> {
            unreachable()
        }
        fn revoke<'a>(&'a self, _: &'a ServerUrl, _: &'a str, _: &'a str) -> Answer<'a, ()> {
            unreachable()
        }
        fn set_push_target<'a>(
            &'a self,
            _: &'a ServerUrl,
            _: &'a str,
            _: Option<&'a PushTarget>,
        ) -> Answer<'a, ()> {
            unreachable()
        }
        fn push_item<'a>(
            &'a self,
            _: &'a ServerUrl,
            _: &'a str,
            _: &'a PushedItem,
        ) -> Answer<'a, Vec<u8>> {
            unreachable()
        }
        fn auth_config<'a>(&'a self, _: &'a ServerUrl) -> Answer<'a, AuthConfig> {
            unreachable()
        }
        fn enroll<'a>(
            &'a self,
            _: &'a ServerUrl,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: Option<&'a str>,
        ) -> Answer<'a, Enrolled> {
            unreachable()
        }
        fn attest<'a>(&'a self, _: &'a ServerUrl, _: &'a str, _: &'a str) -> Answer<'a, Attested> {
            unreachable()
        }
        fn enrolments<'a>(&'a self, _: &'a ServerUrl, _: &'a str) -> Answer<'a, Vec<Enrolment>> {
            unreachable()
        }
    }
}
