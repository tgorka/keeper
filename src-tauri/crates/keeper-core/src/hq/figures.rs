//! What the person's devices share of what they use (graph-modules E05 S3,
//! D-91). A device that shares has one document present on the directory's key
//! of the person's own drive: the version, the time and the figures. The
//! server passes it on and keeps nothing, so it is no row and no event, and it
//! goes when the device's connection does. When this device tells its own is
//! `keeper-daemon`'s `device_figures` to say; here is where it may stand, and
//! what is heard of the others', put on the status' devices by their client id.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::watch;

use super::vm::{DeviceFiguresVm, HqDeviceVm, HqSharing};
use super::{instances, lock, Arc, Hq, Replica};
use keeper_ports::ReplicaError;

/// The document's version, its `v`. One of another version is not read.
pub const VERSION: u64 = 1;

/// How long after a frame of the socket the documents are read, once for every
/// frame that came meanwhile: an answer an agent is writing is many a second.
const LOOK_AFTER: Duration = Duration::from_secs(1);

impl DeviceFiguresVm {
    /// What stands on the key.
    #[must_use]
    pub fn document(&self) -> Value {
        let mut document = serde_json::to_value(self).unwrap_or_default();
        if let Value::Object(fields) = &mut document {
            fields.insert("v".to_owned(), VERSION.into());
        }
        document
    }

    /// `None` for a document of another version, or one that says what no
    /// device can use.
    #[must_use]
    pub fn read(document: &Value) -> Option<Self> {
        if document.get("v")?.as_u64()? != VERSION {
            return None;
        }
        let figures: Self = serde_json::from_value(document.clone()).ok()?;
        [figures.cpu_percent, figures.keeper_cpu_percent]
            .iter()
            .flatten()
            .all(|percent| (0.0..=100.0).contains(percent))
            .then_some(figures)
    }
}

/// One of the person's own drives, and whether this device hears who is
/// present on it now: its socket is up, and everybody who was there before
/// this device has reached it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnDrive {
    pub domain: String,
    pub heard: bool,
}

/// What this device has heard of the others' figures.
pub(super) struct Figures {
    own: watch::Sender<Vec<OwnDrive>>,
    known: Mutex<Known>,
    /// How often a look at the documents was asked for, and whether one is
    /// under way, which looks again while more are.
    asked: AtomicU64,
    looking: AtomicBool,
}

/// What was heard of a device that shared since keeper started.
enum Heard {
    Figures(DeviceFiguresVm),
    /// Its document does not read.
    Unread,
    /// It has none any more.
    Gone,
}

#[derive(Default)]
struct Known {
    /// The documents were read since one of the person's own drives is heard.
    heard: bool,
    /// How often none was heard any more: a look begun before that does not count.
    lost: u64,
    /// By client id.
    sharing: BTreeMap<String, Heard>,
    /// The drives this device's own document stands on. The server sends nobody
    /// their own back.
    told: BTreeSet<String>,
}

impl Default for Figures {
    fn default() -> Self {
        Self {
            own: watch::channel(Vec::new()).0,
            known: Mutex::default(),
            asked: AtomicU64::new(0),
            looking: AtomicBool::new(false),
        }
    }
}

impl Figures {
    /// Say on each of `devices` what it shares; whether that changed one.
    pub(super) fn say(&self, devices: &mut [HqDeviceVm]) -> bool {
        let known = lock(&self.known);
        let mut changed = false;
        for device in devices {
            let (sharing, figures) = match known.sharing.get(&device.client_id) {
                _ if device.this_device && known.told.is_empty() => (HqSharing::Nothing, None),
                _ if device.this_device => (HqSharing::Shares, None),
                _ if !known.heard => (HqSharing::Unknown, None),
                None => (HqSharing::Nothing, None),
                Some(Heard::Gone) => (HqSharing::Away, None),
                Some(Heard::Unread) => (HqSharing::Shares, None),
                Some(Heard::Figures(figures)) => (HqSharing::Shares, Some(figures.clone())),
            };
            changed |= device.sharing != sharing || device.figures != figures;
            device.sharing = sharing;
            device.figures = figures;
        }
        changed
    }

    /// With none of `own` heard, nothing is known of the others until the next
    /// look; with none at all, nothing is remembered of them.
    fn follow(&self, own: &[OwnDrive]) {
        let mut known = lock(&self.known);
        if !own.iter().any(|drive| drive.heard) {
            known.heard = false;
            known.lost += 1;
        }
        if own.is_empty() {
            known.sharing.clear();
        }
        // A document goes with the connection it was told over.
        let heard = |domain: &String| own.iter().any(|d| d.heard && d.domain == *domain);
        known.told.retain(heard);
    }

    /// `now` is every document that stands, as a look saw it that began at
    /// `lost`: who shared and is not in it is gone.
    fn heard(&self, lost: u64, now: BTreeMap<String, Option<DeviceFiguresVm>>) {
        let mut known = lock(&self.known);
        if known.lost != lost {
            return;
        }
        known.heard = true;
        for heard in known.sharing.values_mut() {
            *heard = Heard::Gone;
        }
        for (client, figures) in now {
            let heard = figures.map_or(Heard::Unread, Heard::Figures);
            known.sharing.insert(client, heard);
        }
    }
}

impl Figures {
    /// Whether the look that found `asked` was the last one asked for: then none
    /// is under way any more.
    fn looked(&self, asked: u64) -> bool {
        let latest = || self.asked.load(Ordering::SeqCst) == asked;
        if !latest() {
            return false;
        }
        self.looking.store(false, Ordering::SeqCst);
        // One asked for in between saw a look under way and started none.
        latest() || self.looking.swap(true, Ordering::SeqCst)
    }
}

impl Hq {
    /// The person's own drives this device is linked to, now and at every
    /// change: where its figures may stand, and nowhere else (D-86, INV-1).
    pub fn own_drives(&self) -> watch::Receiver<Vec<OwnDrive>> {
        self.figures.own.subscribe()
    }

    fn own_replicas(&self) -> Vec<(OwnDrive, Arc<dyn Replica>)> {
        let inner = lock(&self.inner);
        let own = |name: &str| {
            let mut domains = inner.domains.domains.iter();
            domains.any(|domain| domain.name == name && domain.is_own())
        };
        let held = inner.dbs.iter();
        held.filter(|db| db.linked && own(&db.name))
            .map(|db| {
                let drive = OwnDrive {
                    domain: db.name.clone(),
                    heard: db.replica.state().presence_known,
                };
                (drive, Arc::clone(&db.replica))
            })
            .collect()
    }

    /// Whether `domain` is the person's own by its directory as the replica has
    /// it now, not as it was last read for the status.
    fn is_own_now(&self, domain: &str, replica: &dyn Replica) -> bool {
        let (kind, me) = {
            let inner = lock(&self.inner);
            let me = inner.pairing.as_ref().map(|p| p.actor_id.clone());
            (inner.domains.kind_of(domain), me)
        };
        let people = me.and_then(|me| keeper_accounts::members(replica, domain, &me));
        kind == Some(keeper_accounts_api::DomainKind::Personal)
            && matches!(people.as_deref(), Some([only]) if only.me)
    }

    /// Tell `figures` on `domain`'s key, or leave it (`None`). The replica's
    /// owner does it, which can be behind a round: call it off the async
    /// workers. Figures go to a drive that is the person's own and whose
    /// present are known, and to no other, whoever asks (INV-1). A leave is
    /// always sent: what the last connection was told is on none after it.
    pub fn tell_figures(
        &self,
        domain: &str,
        figures: Option<&DeviceFiguresVm>,
    ) -> Result<(), ReplicaError> {
        let replica = self.replica(domain).ok_or(ReplicaError::NotSyncing)?;
        if figures.is_some()
            && !(replica.state().presence_known && self.is_own_now(domain, replica.as_ref()))
        {
            return Err(ReplicaError::NotSyncing);
        }
        let document = figures.map(DeviceFiguresVm::document);
        replica.set_presence(&instances::dir_key(domain), document)?;
        {
            let told = &mut lock(&self.figures.known).told;
            match figures {
                Some(_) => told.insert(domain.to_owned()),
                None => told.remove(domain),
            };
        }
        self.say_figures();
        Ok(())
    }

    /// A replica or the person's domains moved: which drives are the person's
    /// own and heard, and what the status says of the devices with that.
    pub(super) fn follow_figures(&self) {
        let own: Vec<OwnDrive> = self
            .own_replicas()
            .into_iter()
            .map(|(drive, _)| drive)
            .collect();
        self.figures.follow(&own);
        self.figures.own.send_if_modified(|current| {
            let changed = *current != own;
            *current = own;
            changed
        });
        self.say_figures();
        self.look_at_figures();
    }

    fn say_figures(&self) {
        self.status
            .send_if_modified(|status| self.figures.say(&mut status.devices));
    }

    /// Read the documents after [`LOOK_AFTER`], while a drive is heard. One look
    /// is under way at a time, however long the replica's owner takes to answer
    /// it, off the async workers.
    pub(super) fn look_at_figures(&self) {
        let heard = self.figures.own.borrow().iter().any(|drive| drive.heard);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if !heard {
            return;
        }
        self.figures.asked.fetch_add(1, Ordering::SeqCst);
        if self.figures.looking.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.me.clone();
        runtime.spawn(async move {
            loop {
                tokio::time::sleep(LOOK_AFTER).await;
                let Some(hq) = me.upgrade() else { return };
                let read = tokio::task::spawn_blocking(move || {
                    let asked = hq.figures.asked.load(Ordering::SeqCst);
                    hq.read_figures();
                    hq.figures.looked(asked)
                });
                match read.await {
                    Ok(true) => return,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(%error, "what the person's devices share could not be read");
                    }
                }
            }
        });
    }

    fn read_figures(&self) {
        let pairing = lock(&self.inner).pairing.clone();
        let Some(me) = pairing.map(|pairing| pairing.actor_id) else {
            return;
        };
        let lost = lock(&self.figures.known).lost;
        let mut heard = self.own_replicas();
        heard.retain(|(drive, _)| drive.heard);
        if heard.is_empty() {
            return;
        }
        let mut now = BTreeMap::new();
        for (drive, replica) in heard {
            match replica.presence(&instances::dir_key(&drive.domain)) {
                // The agents' runtimes stand on the key too.
                Ok(peers) => now.extend(
                    peers
                        .into_iter()
                        .filter(|peer| peer.actor_id == me)
                        .map(|peer| (peer.client_id, DeviceFiguresVm::read(&peer.doc))),
                ),
                Err(error) => {
                    tracing::debug!(database = %drive.domain, %error, "a directory's presence could not be read");
                    return;
                }
            }
        }
        self.figures.heard(lost, now);
        self.say_figures();
    }
}
