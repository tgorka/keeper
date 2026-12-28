//! The account's settings where this process holds the replicas itself: a phone, a tablet, a
//! Mac without keeperd. Each test runs whole syncs ([`converge`]) of a signed-in device over
//! an in-memory server, with nobody asked about any preview of their settings: what goes
//! with the account went without it before there was one.
//!
//! The replica obeys the rule the window gives its own ([`EmbeddedConsentPolicy`]), and
//! pulls only when a test says so ([`Here::round`]).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use keeper_core::org_account::manifest::{
    matrix_offer_values, provider_offer_values, MatrixRecord,
};
use keeper_core::providers::store;
use keeper_daemon::test_support::{
    holding_opened_with_pairing_actor, Discovers, SignedInAs, TEST_SERVER,
};
use keeper_hq_client::Hq;
use keeper_ports::{Replica as _, Unit};
use keeper_replica::UnitExclusionPolicy as _;
use keeper_settings::device::ThisDevice;
use keeper_settings::records::VALUES;
use keeper_settings::{moved, Settings, Table as _};
use keeper_settings_api::record::Device;
use keeper_testkit::hub::{Hub, HubReplica};
use serde_json::{json, Map, Value};

use super::*;
use crate::hq_ipc::EmbeddedConsentPolicy;

const HOME: &str = "home";
const ORG: &str = "org";
const ACCOUNT: &str = "acme";
const ISSUER: &str = "https://id.acme.dev";
/// Who has signed in, as the account and as the domain name them.
const ANA: &str = "ana";
const PHONE: &str = "01JPH0NE000000000000000000";
/// This machine, as an earlier installation of keeper wrote it into the account.
const BEFORE: &str = "01JBEF0RE00000000000000000";

const ACME: &str = r#"{
    "version": 1,
    "id": "acme",
    "name": "Acme",
    "auth": { "issuer": "https://id.acme.dev", "client_id": "keeper" },
    "config": { "url": "https://git.acme.dev/people/keeper-config.git" }
}"#;

pub(crate) struct Folder(pub(crate) PathBuf);

impl Platform for Folder {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        Ok(self.0.clone())
    }
    fn keychain_set(&self, _: &str, _: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn keychain_get(&self, _: &str) -> Result<Option<String>, CoreError> {
        Ok(None)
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

fn who(sub: &str) -> Identity {
    Identity {
        iss: ISSUER.to_owned(),
        sub: sub.to_owned(),
        login: sub.to_owned(),
        display_name: sub.to_owned(),
        email: None,
        roles: Vec::new(),
    }
}

/// This device's replicas, as its last opening made them.
#[derive(Clone)]
struct Opens {
    home: Hub,
    org: Hub,
    opened: Arc<Mutex<BTreeMap<String, Arc<HubReplica>>>>,
}

impl keeper_ports::Opener for Opens {
    fn open(
        &self,
        spec: keeper_ports::ReplicaSpec,
    ) -> Result<Arc<dyn keeper_ports::Replica>, keeper_ports::ReplicaError> {
        let hub = if spec.database == HOME {
            &self.home
        } else {
            &self.org
        };
        let replica = hub.replica("dev1");
        for unit in spec.units {
            replica.subscribe(unit)?;
        }
        replica.set_online(spec.link.is_some());
        replica.sync_now();
        lock(&self.opened).insert(spec.database, Arc::clone(&replica));
        Ok(replica)
    }

    fn remove(&self, _: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

/// Whose sign-in the server says paired this device.
enum Paired {
    /// This person's.
    Of(&'static str),
    /// Somebody's: an older keeper did not keep whose.
    Unsaid,
    /// Nobody's: it was paired by a code.
    ByCode,
}

/// This device, with Ana signed in and nothing of hers here yet.
struct Here {
    hq: Arc<Hq>,
    platform: Arc<dyn Platform>,
    policy: EmbeddedConsentPolicy,
    replicas: Opens,
    dir: tempfile::TempDir,
}

async fn here(home: &Hub) -> Here {
    paired(home, Hub::new(), Paired::Of(ANA)).await
}

async fn paired(home: &Hub, org: Hub, by: Paired) -> Here {
    let dir = tempfile::tempdir().expect("a folder");
    let replicas = Opens {
        home: home.clone(),
        org,
        opened: Arc::default(),
    };
    let (bound, subject) = match by {
        Paired::Of(sub) => (true, Some(preview_subject_hash(ISSUER, sub))),
        Paired::Unsaid => (true, None),
        Paired::ByCode => (false, None),
    };
    let (hq, _) = holding_opened_with_pairing_actor(
        (TEST_SERVER, "keeper-test"),
        dir.path(),
        HOME,
        ANA,
        |_| (),
        Discovers::of_an_organisation(HOME, ORG),
        Arc::new(replicas.clone()),
        Arc::new(SignedInAs(preview_subject_hash(ISSUER, ANA))),
        bound,
        subject.as_deref(),
    )
    .await;
    until("both domains are linked", || {
        hq.domain_link(HOME).is_some() && hq.domain_link(ORG).is_some()
    })
    .await;
    crate::hq_ipc::serve_for_test(&hq);
    let service = Arc::new(std::sync::OnceLock::new());
    let _ = service.set(Arc::downgrade(&hq));
    let platform: Arc<dyn Platform> = Arc::new(Folder(dir.path().to_path_buf()));
    let policy = EmbeddedConsentPolicy::new(Arc::clone(&platform), service);
    *lock(&RUNTIME.inner) = Inner {
        descriptor: Some(descriptor::parse_json(ACME).expect("a descriptor")),
        identity: Some(who(ANA)),
        wanted_device: Some("tablet".to_owned()),
        waits_for_settings: true,
        ..Inner::default()
    };
    Here {
        hq,
        platform,
        policy,
        replicas,
        dir,
    }
}

async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(std::time::Instant::now() < deadline, "not in time: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

impl Here {
    fn data(&self) -> &Path {
        self.dir.path()
    }

    fn table(&self) -> account_settings::RecordTable<'_> {
        account_settings::RecordTable {
            data_dir: self.data(),
        }
    }

    fn replica(&self, domain: &str) -> Arc<HubReplica> {
        Arc::clone(lock(&self.replicas.opened).get(domain).expect("opened"))
    }

    /// One whole sync.
    async fn sync(&self) {
        let flows = Arc::new(OAuthFlowRegistry::new());
        let attempt = Box::pin(converge(Arc::clone(&self.platform), flows, false)).await;
        assert_eq!(attempt, AccountAttemptVm::Done);
    }

    /// What a change of the replicas has the preview do.
    fn change(&self) -> impl std::future::Future<Output = bool> + Send + 'static {
        let (platform, hq) = (Arc::clone(&self.platform), Arc::clone(&self.hq));
        let dir = self.data().to_path_buf();
        async move { preview_follows_change(&platform, &dir, &hq, &Mutex::default()).await }
    }

    /// The list of drives this device transcribes for whoever's it is.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn list(&self) -> keeper_daemon::arrivals_here::ArrivalsHere {
        match crate::wire::arrivals_here(self.data()).expect("reads") {
            keeper_daemon::arrivals_here::Kept::List(list) => list,
            keeper_daemon::arrivals_here::Kept::NotYet => panic!("nobody has looked"),
        }
    }

    /// Ana turned one drive on here.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn transcribes(&self) -> keeper_daemon::arrivals_here::ArrivalsHere {
        use keeper_daemon::arrivals_here::{ArrivalsHere, Place};
        let mine = preview_subject_hash(ISSUER, ANA);
        let papers = "files:https://hq.example/home/papers";
        let list = ArrivalsHere::default().after(&mine, ANA, papers, Some(Place::On));
        crate::wire::keep_arrivals_here(self.data(), &list).expect("kept");
        list
    }

    /// A round of both replicas with the server, after what their rule excludes went.
    fn round(&self) {
        let home = self.replica(HOME);
        if self
            .policy
            .excluded_scope_keys()
            .contains(&"settings_owner".to_owned())
        {
            home.unsubscribe(Unit::of("settings_owner", ANA))
                .expect("released");
        }
        home.sync_now();
        self.replica(ORG).sync_now();
    }

    /// What comes and goes with the account from a first launch on: the sync asks for the
    /// records, they come, and the next one takes and gives.
    async fn settle(&self) {
        for _ in 0..2 {
            self.sync().await;
            self.round();
        }
    }

    /// Whether the person's records are on this device.
    fn holds_records(&self) -> bool {
        let granted = self.replica(HOME).granted(VALUES, "settings_owner");
        granted.expect("answers").iter().any(|owner| owner == ANA)
    }

    /// Whether a change of the replicas asks for a sync.
    async fn wakes(&self) -> bool {
        let (hq, dir) = (Arc::clone(&self.hq), self.data().to_path_buf());
        tokio::task::spawn_blocking(move || {
            crate::account_move::seed_work_ready(&hq, &dir, ACCOUNT)
        })
        .await
        .expect("looked")
    }
}

/// Another device of Ana's, which writes into her account.
fn phone(home: &Hub) -> (Settings, Arc<HubReplica>) {
    device_of_hers(home, "phone.1", PHONE, "mobile", None)
}

fn device_of_hers(
    home: &Hub,
    client: &str,
    id: &str,
    class: &str,
    machine: Option<String>,
) -> (Settings, Arc<HubReplica>) {
    let (source, replica) = home.source(HOME, ANA, client);
    let this = ThisDevice {
        device_id: id.to_owned(),
        name: client.to_owned(),
        class: class.to_owned(),
        platform: std::env::consts::OS.to_owned(),
        version: KEEPER_VERSION.to_owned(),
        machine,
    };
    let asked = moved::link(source.clone(), &this, 1).expect("asks");
    assert!(asked.is_none());
    replica.sync_now();
    let (settings, _) = moved::link(source, &this, 1)
        .expect("binds")
        .expect("granted");
    replica.sync_now();
    (settings, replica)
}

/// What her account holds under `key`, by the device it is of (`*`: all of them).
fn in_account(home: &Hub, key: &str) -> BTreeMap<String, String> {
    let text = |row: &Map<String, Value>, column: &str| {
        row.get(column)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    home.rows(VALUES)
        .iter()
        .filter(|row| text(row, "key") == key)
        .map(|row| (text(row, "device"), text(row, "value")))
        .collect()
}

fn provider(name: &str, base_url: &str, devices: &[&str]) -> ProviderRecord {
    ProviderRecord {
        kind: "openai".to_owned(),
        name: name.to_owned(),
        base_url: base_url.to_owned(),
        credential: "own".to_owned(),
        read_timeout_ms: None,
        devices: devices.iter().map(|&device| device.to_owned()).collect(),
        extra: BTreeMap::new(),
    }
}

/// An organisation whose devices of this one's class begin with this language of dictation:
/// what a class is given is a device's own.
fn organisation(locale: &str) -> Hub {
    let org = Hub::new();
    let class = keeper_settings::seed::class_settings(device_class().as_str());
    let given = format!("[settings]\n\"voice.locale\" = \"{locale}\"\n");
    let template = json!({
        "key": class, "dir": ORG, "value": serde_json::to_string(&given).expect("json"),
        "value_blob": null, "revision": 1, "issuer": "admin", "updated_at_ms": 1,
    });
    let template = template.as_object().expect("a row");
    org.put("config_values", template.clone());
    org
}

/// A setting chosen on another device comes here, and one chosen here goes to the account.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_go_both_ways() {
    let home = Hub::checking_settings();
    let (hers, phone) = phone(&home);
    let said = hers.write(&Device::Person, "notify.dnd_global", Some("1"), 2);
    said.expect("said on the phone");
    phone.sync_now();

    let here = here(&home).await;
    here.settle().await;
    assert_eq!(here.table().get("notify.dnd_global").as_deref(), Some("1"));
    assert!(crate::account_move::has_moved(here.data(), ACCOUNT));
    assert!(
        !lock(&RUNTIME.inner).waits_for_settings,
        "nothing waits any more"
    );

    registry::set_setting(here.data(), "sync.list_folded", "7").expect("chosen here");
    crate::account_move::note_changed(here.data(), ACCOUNT, "sync.list_folded");
    here.sync().await;
    here.round();
    let sent = in_account(&home, "sync.list_folded");
    assert_eq!(sent.get("*").map(String::as_str), Some("7"));
}

/// A model provider of another device is offered here, and one added here is written into
/// the account.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_providers_go_both_ways() {
    let home = Hub::checking_settings();
    let (hers, phone) = phone(&home);
    let theirs = provider_offer_values(&[provider("Work", "https://work.acme.dev", &["phone"])]);
    moved::converge(&hers, &Device::Person, "offer:provider:", &theirs, 2).expect("offered");
    phone.sync_now();

    let here = here(&home).await;
    let mine = Provider {
        id: "p1".to_owned(),
        kind: ProviderKind::OpenAi,
        name: "Lab".to_owned(),
        base_url: "https://lab.acme.dev".to_owned(),
        created_ms: 1,
    };
    store::insert_provider(here.data(), &mine).expect("added here");
    here.settle().await;
    here.settle().await;

    let offered = lock(&RUNTIME.inner).offered_providers.clone();
    assert!(offered.iter().any(|one| one.name == "Work"), "{offered:?}");
    assert_eq!(
        lock(&RUNTIME.inner).offers.providers.len(),
        1,
        "the phone's alone"
    );
    let sent = in_account(&home, "offer:provider:openai@https://lab.acme.dev");
    assert!(
        sent.get("*").is_some_and(|one| one.contains("tablet")),
        "{sent:?}"
    );
}

/// A Matrix account of another device is offered here, and one signed in here is written
/// into the account.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn matrix_accounts_go_both_ways() {
    let home = Hub::checking_settings();
    let (hers, phone) = phone(&home);
    let theirs = matrix_offer_values(&[MatrixRecord {
        user_id: "@ana:acme.dev".to_owned(),
        homeserver_url: "https://matrix.acme.dev".to_owned(),
        kind: "password".to_owned(),
        devices: vec!["phone".to_owned()],
        extra: BTreeMap::new(),
    }]);
    moved::converge(&hers, &Device::Person, "offer:matrix:", &theirs, 2).expect("offered");
    phone.sync_now();

    let here = here(&home).await;
    let mine = ("@ana:lab.dev", "https://matrix.lab.dev");
    registry::insert_account(here.data(), "m1", mine.0, mine.1, "D1", 1, 0, "password")
        .expect("signed in here");
    here.settle().await;
    here.settle().await;

    let offers = lock(&RUNTIME.inner).offers.clone();
    assert_eq!(offers.matrix.len(), 1, "the phone's alone: {offers:?}");
    let sent = in_account(&home, "offer:matrix:@ana:lab.dev");
    assert!(
        sent.get("*").is_some_and(|one| one.contains("tablet")),
        "{sent:?}"
    );
}

/// The person's domain lists these drives; and how a setting of this device names them.
fn lists_drives(home: &Hub, names: &[&str]) -> Vec<keeper_files_api::roles::FilesRef> {
    let drives: Vec<Value> = names
        .iter()
        .map(|name| json!({"name": name, "root_id": format!("root-{name}")}))
        .collect();
    let head = json!({"id": HOME, "domain": HOME, "drives": drives});
    home.put("files_head", head.as_object().expect("a row").clone());
    let named = |name: &&str| keeper_files_api::roles::FilesRef::new(TEST_SERVER, HOME, name);
    names.iter().map(named).collect()
}

/// The drive chosen for the notes is kept in the account under a name every device can
/// read. It comes back when keeper is installed anew on this machine, and another one
/// chosen here takes its place there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chosen_drive_comes_back_and_goes() {
    const NOTES: &str = "notes.active_vault";
    let home = Hub::checking_settings();
    let drives = lists_drives(&home, &["papers", "photos"]);
    let (papers, photos) = (&drives[0], &drives[1]);
    let machine = machine_fingerprint(ANA).expect("this machine has an id");
    let (hers, old) = device_of_hers(&home, "old.1", BEFORE, "desktop", Some(machine));
    let device = Device::Device(BEFORE.to_owned());
    hers.write(&device, NOTES, Some(&papers.to_string()), 2)
        .expect("chosen before");
    old.sync_now();

    let here = here(&home).await;
    here.settle().await;
    here.settle().await;
    assert_eq!(here.table().get(NOTES), Some(papers.drive_id()));

    registry::set_setting(here.data(), NOTES, &photos.drive_id()).expect("chosen here");
    crate::account_move::note_changed(here.data(), ACCOUNT, NOTES);
    here.sync().await;
    here.round();
    let sent = in_account(&home, NOTES);
    assert_eq!(sent.get(BEFORE), Some(&photos.to_string()), "{sent:?}");
}

/// What the organisation gives everybody to begin with reaches a new device, also when its
/// domain answers after the person's own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_organisations_templates_reach_a_new_device() {
    let home = Hub::checking_settings();
    let here = paired(&home, organisation("pl-PL"), Paired::Of(ANA)).await;
    here.sync().await;
    here.round();
    assert!(
        here.wakes().await,
        "the records came: a sync is due without a restart"
    );
    here.sync().await;
    here.round();
    assert_eq!(here.table().get("voice.locale").as_deref(), Some("pl-PL"));
    assert!(crate::account_move::has_seeded(here.data(), ACCOUNT));
    assert!(!here.wakes().await, "and then none is");
}

/// Neither an older keeper's pairing, whose person the server has not said yet, nor one
/// by a code kept the settings from going with the account.
async fn syncs_when(by: Paired) {
    let home = Hub::checking_settings();
    let (hers, phone) = phone(&home);
    let said = hers.write(&Device::Person, "notify.dnd_global", Some("1"), 2);
    said.expect("said on the phone");
    phone.sync_now();
    let here = paired(&home, Hub::new(), by).await;
    here.settle().await;
    assert_eq!(here.table().get("notify.dnd_global").as_deref(), Some("1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_come_while_the_server_has_not_said_whose_the_pairing_is() {
    syncs_when(Paired::Unsaid).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_come_to_a_device_paired_by_a_code() {
    syncs_when(Paired::ByCode).await;
}

/// The person says no to the preview, signs out and signs in again: the records stay on the
/// device all the while, and the sync goes on where it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn neither_the_preview_nor_a_sign_out_takes_the_records_away() {
    let home = Hub::checking_settings();
    let here = here(&home).await;
    here.settle().await;
    assert!(here.holds_records());
    let bound = crate::account_move::bound_id(here.data(), ACCOUNT).expect("bound");

    let release = || async {
        let (platform, dir, hq) = (
            Arc::clone(&here.platform),
            here.data().to_path_buf(),
            Arc::clone(&here.hq),
        );
        let done = tokio::task::spawn_blocking(move || {
            embedded_hold_or_release(platform.as_ref(), &dir, &hq, false)
        });
        assert!(done.await.expect("ran").expect("decided"));
        here.round();
    };
    persist_embedded_preview_opt_in(here.data(), false, None, None).expect("said no");
    release().await;
    assert!(
        here.holds_records(),
        "the preview is not what they are here for"
    );

    let out = clear_preview_state_for_account_change(here.data(), Leaving::SignedOut).await;
    out.expect("signs out");
    crate::account_move::clear_seeded(here.data(), ACCOUNT);
    lock(&RUNTIME.inner).identity = None;
    release().await;
    assert!(here.holds_records(), "they wait for whoever signs in again");
    assert_eq!(
        crate::account_move::bound_id(here.data(), ACCOUNT),
        Some(bound)
    );

    registry::set_setting(here.data(), "sync.list_folded", "7").expect("chosen meanwhile");
    crate::account_move::note_changed(here.data(), ACCOUNT, "sync.list_folded");
    lock(&RUNTIME.inner).identity = Some(who(ANA));
    here.sync().await;
    here.round();
    let sent = in_account(&home, "sync.list_folded");
    assert_eq!(sent.get("*").map(String::as_str), Some("7"));

    lock(&RUNTIME.inner).descriptor = None;
    here.round();
    assert!(
        !here.holds_records(),
        "without an account nothing of it stays"
    );
}

/// Records that were let go come back by themselves: the change of the replicas that
/// brings them asks for the sync that takes them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn records_that_were_let_go_are_asked_for_and_taken_when_they_come() {
    let home = Hub::checking_settings();
    let here = paired(&home, organisation("pl-PL"), Paired::Of(ANA)).await;
    here.settle().await;
    assert!(!here.wakes().await, "nothing waits");
    embedded_unsubscribe_settings_owner(&here.hq).expect("let go, as beside keeperd");

    here.sync().await;
    assert!(!here.wakes().await, "asked for, and not here yet");
    here.round();
    assert!(here.wakes().await, "here now");
    here.sync().await;
    here.round();
    assert!(!here.wakes().await, "and taken");
}

/// Where the server says that this device is paired for somebody else than who is signed
/// in, nothing of that person's is taken, offered or written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_of_another_persons_pairing_is_taken() {
    let home = Hub::checking_settings();
    let here = here(&home).await;
    here.settle().await;
    let records = home.rows(VALUES).len();
    let (hers, phone) = phone(&home);
    let said = hers.write(&Device::Person, "notify.dnd_global", Some("1"), 2);
    said.expect("said on the phone");
    let theirs = provider_offer_values(&[provider("Work", "https://work.acme.dev", &["phone"])]);
    moved::converge(&hers, &Device::Person, "offer:provider:", &theirs, 2).expect("offered");
    phone.sync_now();
    here.round();

    lock(&RUNTIME.inner).identity = Some(who("ben"));
    registry::set_setting(here.data(), "sync.list_folded", "7").expect("chosen by Ben");
    crate::account_move::note_changed(here.data(), ACCOUNT, "sync.list_folded");
    here.sync().await;
    // The replicas tick, and `watch_hq` has the preview look at it: until that has seen
    // once what an older keeper did here, the records stay whoever signs in.
    assert!(here.change().await);
    here.round();
    here.sync().await;
    assert_eq!(here.table().get("notify.dnd_global"), None);
    assert!(lock(&RUNTIME.inner).offered_providers.is_empty());
    assert!(
        lock(&RUNTIME.inner).waits_for_settings,
        "and Ben is not told that he is up to date"
    );
    assert_eq!(
        home.rows(VALUES).len(),
        records + 2,
        "the phone's two alone"
    );
    assert!(!here.holds_records(), "and what was here of theirs went");
}

/// Being bound to an old record of this machine turns nothing on: the drive that record
/// names it for stays off until the person says so here.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_taken_over_turns_no_transcription_on() {
    use keeper_daemon::arrivals_here::{ArrivalsHere, Kept};
    let home = Hub::checking_settings();
    let papers = lists_drives(&home, &["papers"])[0].to_string();
    let machine = machine_fingerprint(ANA).expect("this machine has an id");
    let (hers, old) = device_of_hers(&home, "old.1", BEFORE, "desktop", Some(machine));
    keeper_settings::transcriber::say(&hers, &papers, true, 2).expect("turned on there");
    old.sync_now();

    let here = here(&home).await;
    here.settle().await;
    let bound = crate::account_move::bound_id(here.data(), ACCOUNT);
    assert_eq!(bound.as_deref(), Some(BEFORE), "it is that device");
    let list = crate::wire::arrivals_here(here.data()).expect("reads");
    assert_eq!(list, Kept::List(ArrivalsHere::default()));
}

/// Pairing anew changes nothing of what goes with the person, whether the code is taken or
/// mistyped: the settings and the drives this device transcribes go on. Only forgetting the
/// server or the account empties that list.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_leaves_the_settings_and_the_drives_as_they_were() {
    let home = Hub::checking_settings();
    let here = here(&home).await;
    here.settle().await;
    let list = here.transcribes();

    for answer in [Err(refusal("That code is not right.")), Ok(())] {
        let taken = answer.is_ok();
        let paired = with_embedded_pairing(here.data(), async { answer }).await;
        assert_eq!(paired.is_ok(), taken);
        here.round();
        assert!(here.holds_records());
        assert_eq!(here.list(), list, "taken: {taken}");
    }
    let refused = async { Err::<(), _>(refusal("The server did not answer.")) };
    let refused = with_embedded_server_forget(here.data(), refused).await;
    refused.expect_err("not forgotten");
    assert_eq!(here.list(), list);
    let forgotten = with_embedded_server_forget(here.data(), async { Ok(()) }).await;
    forgotten.expect("forgotten");
    assert!(here.list().drives.is_empty());
}

/// The account set up anew and somebody else's sign-in leave Ana's list to her: it goes on
/// when she is back, and nobody else can use it. Forgetting the account empties it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_drives_wait_for_their_person_until_the_account_is_forgotten() {
    let home = Hub::checking_settings();
    let here = here(&home).await;
    here.settle().await;
    let list = here.transcribes();
    let leaves = |how| clear_preview_state_for_account_change(here.data(), how);

    leaves(Leaving::SignedOut).await.expect("signs out");
    forget_local_state(here.data(), ACCOUNT).expect("set up anew");
    assert_eq!(here.list(), list);
    let ben = crate::account_move::PreviewPrincipal::SignedIn(preview_subject_hash(ISSUER, "ben"));
    let his = arrivals_list(here.data(), &ben, Some(&here.hq)).expect("reads");
    assert!(his.drives.is_empty());

    leaves(Leaving::Forgotten).await.expect("forgets");
    assert!(here.list().drives.is_empty());
}

/// A setting changed while the replicas tick is synced: what the preview does of such a
/// change never keeps a sync from running.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_of_the_replicas_stops_no_sync() {
    let home = Hub::checking_settings();
    let here = here(&home).await;
    here.settle().await;

    let busy = EMBEDDED_OPT_IN_GATE.lock().await;
    let change = tokio::spawn(here.change());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!change.is_finished(), "at work on the change");

    registry::set_setting(here.data(), "sync.list_folded", "7").expect("chosen here");
    crate::account_move::note_changed(here.data(), ACCOUNT, "sync.list_folded");
    RUNTIME.dirty.store(true, Ordering::SeqCst);
    let flows = Arc::new(OAuthFlowRegistry::new());
    Box::pin(sync(Arc::clone(&here.platform), flows, false)).await;
    assert!(!RUNTIME.dirty.load(Ordering::SeqCst), "the sync ran");
    here.round();
    let sent = in_account(&home, "sync.list_folded");
    assert_eq!(sent.get("*").map(String::as_str), Some("7"));
    drop(busy);
    assert!(change.await.expect("ends"));
}

/// A device started without its records, which it let go before, asks for them as soon as
/// its domain is linked, though the sync at the start came too early for that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_asks_for_records_that_were_let_go() {
    let home = Hub::checking_settings();
    let here = here(&home).await;
    registry::set_setting(here.data(), "account.acme.moved", "1").expect("moved before");
    crate::account_move::adopt_existing(here.data(), ACCOUNT, true);
    assert!(crate::account_move::has_seeded(here.data(), ACCOUNT));

    assert!(!here.wakes().await, "asked for, and not here yet");
    here.round();
    assert!(here.wakes().await, "here now");
    here.sync().await;
    here.round();
    assert!(!here.wakes().await, "and taken");
}

/// One that has them all along is not synced once more for them at each start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_with_the_records_here_asks_for_nothing() {
    let home = Hub::checking_settings();
    let here = here(&home).await;
    registry::set_setting(here.data(), "account.acme.moved", "1").expect("moved before");
    crate::account_move::adopt_existing(here.data(), ACCOUNT, true);
    let kept = here.replica(HOME);
    kept.subscribe(Unit::of("settings_owner", ANA))
        .expect("as before");
    kept.sync_now();
    assert!(!here.wakes().await);
    assert!(!here.wakes().await);
}

/// A device whose record is refused, a data folder copied to another machine, asks for the
/// records once and then rests: no sync after sync at every change of the replicas.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_record_starts_no_round_of_syncs() {
    let home = Hub::checking_settings();
    let here = here(&home).await;
    registry::set_setting(here.data(), "account.acme.moved", "1").expect("moved before");
    crate::account_move::adopt_existing(here.data(), ACCOUNT, true);
    let copied = keeper_settings::identity::device_id(here.data()).expect("its id");
    let another = Some("b".repeat(64));
    let (hers, old) = device_of_hers(&home, "old.1", &copied, "desktop", another);
    // Used today, so nobody takes it over.
    let source = hers.source().expect("linked");
    let this = ThisDevice {
        device_id: copied.clone(),
        name: "today".to_owned(),
        class: "desktop".to_owned(),
        platform: std::env::consts::OS.to_owned(),
        version: KEEPER_VERSION.to_owned(),
        machine: Some("b".repeat(64)),
    };
    moved::link(source.clone(), &this, now_ms()).expect("binds");
    old.sync_now();

    here.settle().await;
    assert_eq!(crate::account_move::bound_id(here.data(), ACCOUNT), None);
    assert!(here.holds_records());
    assert!(!here.wakes().await, "it rests");
}

/// A sync somebody asked for while another holds the gate is not forgotten.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sync_that_finds_the_gate_taken_is_owed() {
    let home = Hub::checking_settings();
    let here = here(&home).await;
    let gate = RUNTIME.gate.lock().await;
    RUNTIME.dirty.store(false, Ordering::SeqCst);
    let flows = || Arc::new(OAuthFlowRegistry::new());
    Box::pin(sync(Arc::clone(&here.platform), flows(), true)).await;
    assert!(RUNTIME.dirty.load(Ordering::SeqCst), "owed");
    drop(gate);
    Box::pin(sync(Arc::clone(&here.platform), flows(), false)).await;
    assert!(!RUNTIME.dirty.load(Ordering::SeqCst), "and run");
}
