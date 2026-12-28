//! What arrives in a drive and is transcribed by itself (D-73), beside the preview of the
//! account's settings: where it runs today it goes on, where it does not it starts only
//! at the person's word on this device, and the preview says so in rows of its own. Over
//! a real `Hq`, `wire/state.db` and the settings-checked server of `keeper-testkit`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use keeper_files_api::roles::FilesRef;
use keeper_hq_client::Hq;
use keeper_ports::{Replica as _, Unit};
use keeper_settings::device::ThisDevice;
use keeper_settings::live_preview::{ArrivalsOnAccount, OptInBindStatus};
use keeper_settings::records::VALUES;
use keeper_settings::{moved, transcriber};
use keeper_testkit::hub::{Hub, HubReplica};
use keeper_wire_api::DataLock;
use serde_json::{json, Value};

use crate::arrivals_here::{ArrivalsHere, Kept, Place, WAITS_FOR_ACCOUNT, WAITS_FOR_SIGN_IN};
use crate::daemon_hq::{AccountPrincipalState, DaemonConsentPolicy, SubjectReader};
use crate::state::StateStore;
use crate::test_support::{holding_opened_with_pairing_actor, Discovers, SignedInAs, TEST_SERVER};
use crate::tests_replicas::private_dir;
use crate::window::settings_preview::{
    arrivals_can_be_asked, arrivals_list, arrivals_list_to_show, ask_for_arrivals, bound_device_id,
    consent_of_another, follow_opt_in, forget_preview_state, keep_arrivals_word, preview_live,
    set_opt_in, signed_out, try_opt_in_bind, AccountSettingsPreviewAsk, OptInAsk,
};

const DOMAIN: &str = "alpha";
const ACTOR: &str = "ana";
const CLIENT: &str = "dev1";
const THIS_MAC: &str = "01JDESKB000000000000000000";
const STUDIO: &str = "01JSTUDIO00000000000000000";

fn drive() -> String {
    FilesRef::new(TEST_SERVER, DOMAIN, "notes").to_string()
}

fn machine() -> String {
    "a".repeat(64)
}

/// Opens this device's replica of the person's domain. `left`: as an older keeper left
/// it, with the person's settings among what it pulls.
struct Opens {
    hub: Hub,
    left: bool,
    opened: Arc<Mutex<Vec<Arc<HubReplica>>>>,
}

impl keeper_ports::Opener for Opens {
    fn open(
        &self,
        spec: keeper_ports::ReplicaSpec,
    ) -> Result<Arc<dyn keeper_ports::Replica>, keeper_ports::ReplicaError> {
        let replica = self.hub.replica(CLIENT);
        for unit in spec.units {
            replica.subscribe(unit)?;
        }
        if self.left {
            replica.subscribe(Unit::of("settings_owner", ACTOR))?;
        }
        replica.set_online(spec.link.is_some());
        if spec.link.is_some() {
            replica.sync_now();
        }
        let mut opened = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
        opened.push(Arc::clone(&replica));
        Ok(replica)
    }

    fn remove(&self, _: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

/// A device of the person's in their account, which by its record transcribes `notes`.
fn transcribes_notes(hub: &Hub, client: &str) {
    named_for_notes(hub, client, THIS_MAC, "desk", machine());
}

fn named_for_notes(hub: &Hub, client: &str, device: &str, name: &str, machine: String) {
    let (source, replica) = hub.source(DOMAIN, ACTOR, client);
    let this = ThisDevice {
        device_id: device.to_owned(),
        name: name.to_owned(),
        class: "desktop".to_owned(),
        platform: std::env::consts::OS.to_owned(),
        version: "0.14.0".to_owned(),
        machine: Some(machine),
    };
    assert!(moved::link(source.clone(), &this, 1)
        .expect("link")
        .is_none());
    replica.sync_now();
    let (settings, _) = moved::link(source, &this, 1)
        .expect("bind")
        .expect("granted");
    transcriber::say(&settings, &drive(), true, 2).expect("said");
    replica.sync_now();
}

/// This device under this keeper, with somebody signed in.
struct Mac {
    hub: Hub,
    hq: Arc<Hq>,
    store: Arc<StateStore>,
    who: Arc<Mutex<AccountPrincipalState>>,
    reader: SubjectReader,
    opened: Arc<Mutex<Vec<Arc<HubReplica>>>>,
    ana: String,
    _lock: DataLock,
    dir: tempfile::TempDir,
}

async fn mac(hub: Hub, left: bool) -> Mac {
    opens(hub, left, true, &Discovers::opening(ACTOR, CLIENT, DOMAIN)).await
}

/// [`mac`] by `server`. `verified`: this keeper paired it; else an older one did, which
/// did not keep whose sign-in it was.
async fn opens(hub: Hub, left: bool, verified: bool, server: &Arc<Discovers>) -> Mac {
    let ana = crate::state::preview_subject_hash("https://id.example", "ana");
    paired(hub, left, true, verified.then_some(ana.as_str()), server).await
}

/// [`opens`], paired by a sign-in or by a code.
async fn paired(
    hub: Hub,
    left: bool,
    by_sign_in: bool,
    whose: Option<&str>,
    server: &Arc<Discovers>,
) -> Mac {
    let ana = crate::state::preview_subject_hash("https://id.example", "ana");
    let dir = private_dir();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let opener = Opens {
        hub: hub.clone(),
        left,
        opened: Arc::clone(&opened),
    };
    let (hq, _) = holding_opened_with_pairing_actor(
        (TEST_SERVER, "keeper-test"),
        dir.path(),
        DOMAIN,
        ACTOR,
        |_| (),
        Arc::clone(server) as Arc<dyn keeper_hq_client::routes::Routes>,
        Arc::new(opener),
        Arc::new(SignedInAs(ana.clone())),
        by_sign_in,
        whose,
    )
    .await;
    until("the personal domain opens", || {
        hq.domain_link(DOMAIN).is_some()
    })
    .await;
    let lock = DataLock::acquire(dir.path(), "arrivals here").expect("lock");
    let store = Arc::new(StateStore::open(&lock).expect("store"));
    let who = Arc::new(Mutex::new(AccountPrincipalState::SignedIn(ana.clone())));
    let read = Arc::clone(&who);
    let reader: SubjectReader =
        Arc::new(move || Ok(read.lock().unwrap_or_else(PoisonError::into_inner).clone()));
    Mac {
        hub,
        hq,
        store,
        who,
        reader,
        opened,
        ana,
        _lock: lock,
        dir,
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "not in time: {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

impl Mac {
    fn is(&self, state: AccountPrincipalState) {
        *self.who.lock().unwrap_or_else(PoisonError::into_inner) = state;
    }

    fn sync(&self) {
        let opened = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
        for replica in opened.iter() {
            replica.sync_now();
        }
    }

    /// The drives this device transcribes by itself, for whoever is signed in.
    fn here(&self) -> Vec<String> {
        let list = arrivals_list(&self.hq, &self.store, Some(&self.reader)).expect("the list");
        let on = |(drive, place)| (place == Place::On).then_some(drive);
        list.drives.into_iter().filter_map(on).collect()
    }

    /// How `notes` stands on this device's list, as Settings shows it.
    fn place(&self) -> Option<Place> {
        let reader = Some(&self.reader);
        let shown = arrivals_list_to_show(&self.hq, &self.store, reader).expect("the list");
        shown?.0.drives.get(&drive()).cloned()
    }

    /// The switch in Settings on a device its person's account has no record of.
    fn turns(&self, on: bool) {
        ask_for_arrivals(
            &self.hq,
            &self.store,
            self.dir.path(),
            Some(&self.reader),
            &drive(),
            on,
            Some(machine()),
            200,
        )
        .expect("the switch");
    }

    /// `keeperd`'s follower of the consent and of what waits for the account.
    fn follows(
        &self,
    ) -> (
        tokio::sync::watch::Sender<bool>,
        tokio::task::JoinHandle<()>,
    ) {
        let (quit, stopped) = tokio::sync::watch::channel(false);
        let follower = tokio::spawn(follow_opt_in(
            Arc::clone(&self.hq),
            Arc::clone(&self.store),
            self.dir.path().to_path_buf(),
            Arc::new(tokio::sync::Mutex::new(())),
            Some(Arc::clone(&self.reader)),
            stopped,
        ));
        (quit, follower)
    }

    fn opt_in(&self) -> Option<String> {
        let said = self.store.try_account_settings_preview_opt_in_raw();
        said.expect("read")
    }

    fn device(&self) -> Option<String> {
        bound_device_id(&self.hq, &self.store, self.dir.path(), Some(&self.reader))
            .expect("the device")
    }

    fn holds_records(&self) -> bool {
        let link = self.hq.domain_link(DOMAIN).expect("linked");
        let granted = link.source.replica.granted(VALUES, "settings_owner");
        granted.expect("granted").contains(&ACTOR.to_owned())
    }

    fn agrees_to_the_preview(&self, enabled: bool) {
        let ask = OptInAsk {
            enabled,
            machine: enabled.then(machine),
            subject: enabled.then(|| self.ana.clone()),
        };
        set_opt_in(
            &self.hq,
            &self.store,
            self.dir.path(),
            ask,
            100,
            Some(&self.reader),
        )
        .expect("said of the preview");
        self.sync();
    }

    fn binds(&self) -> OptInBindStatus {
        let status = try_opt_in_bind(
            &self.hq,
            &self.store,
            self.dir.path(),
            101,
            true,
            Some(&self.reader),
        )
        .expect("bound");
        self.sync();
        status
    }

    /// The preview's rows of what arrives, and its text.
    fn rows(&self) -> (Vec<(String, bool, ArrivalsOnAccount, String)>, String) {
        let answer = preview_live(
            &self.hq,
            &self.store,
            self.dir.path(),
            AccountSettingsPreviewAsk::default(),
            Some(&self.reader),
        )
        .expect("the preview");
        let rows = answer.arrivals.into_iter();
        (
            rows.map(|row| (row.drive, row.now, row.account, row.change))
                .collect(),
            answer.table,
        )
    }

    /// Every device's word on who transcribes, as the server has them.
    fn words(&self) -> Vec<Value> {
        self.hub
            .rows(VALUES)
            .into_iter()
            .filter(|row| {
                let key = row.get("key").and_then(Value::as_str);
                key.is_some_and(transcriber::is_word)
            })
            .map(|row| json!([row["device"], row["key"], row["value"]]))
            .collect()
    }
}

/// Where what arrives is transcribed today it still is under this keeper, with nobody
/// asked anything: not at the first start, not whatever is said of the preview, and not
/// for a person who signs out and in again. Nobody else gets it, and forgetting ends it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn where_it_runs_today_it_goes_on_without_a_new_consent() {
    let hub = Hub::checking_settings();
    transcribes_notes(&hub, CLIENT);
    let mac = mac(hub, true).await;
    let words = mac.words();
    let (quit, follower) = mac.follows();

    until("the first look", || !mac.here().is_empty()).await;
    assert_eq!(mac.here(), [drive()]);
    assert_eq!(mac.device().as_deref(), Some(THIS_MAC));
    assert_eq!(mac.opt_in(), None, "nobody was asked");
    // The follower releases the records of a device without the preview; not of this one.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(mac.holds_records());
    let (rows, table) = mac.rows();
    assert_eq!(
        rows,
        [(
            "notes".to_owned(),
            true,
            ArrivalsOnAccount::ThisDevice,
            "Nothing: this device goes on.".to_owned()
        )]
    );
    assert!(
        table.contains("notes: now on; on the account: this device;"),
        "{table}"
    );
    let _ = quit.send(true);
    follower.await.expect("the follower ends");

    mac.agrees_to_the_preview(true);
    assert!(matches!(mac.binds(), OptInBindStatus::Bound { .. }));
    assert_eq!(mac.here(), [drive()]);
    assert_eq!(mac.rows().0[0].2, ArrivalsOnAccount::ThisDevice);
    mac.agrees_to_the_preview(false);
    assert_eq!(
        mac.here(),
        [drive()],
        "taking the preview back ends nothing"
    );
    assert_eq!(mac.device().as_deref(), Some(THIS_MAC));
    assert!(mac.holds_records());

    forget_preview_state(&mac.hq, &mac.store, mac.dir.path(), true).expect("signs out");
    mac.is(AccountPrincipalState::SignedOut);
    assert_eq!((mac.here(), mac.device()), (Vec::new(), None));
    assert_eq!(mac.place(), Some(Place::On), "Settings shows that it waits");
    let (rows, table) = mac.rows();
    assert_eq!((rows[0].1, rows[0].3.as_str()), (false, WAITS_FOR_SIGN_IN));
    assert!(table.contains(WAITS_FOR_SIGN_IN), "{table}");
    let bob = crate::state::preview_subject_hash("https://id.example", "bob");
    mac.is(AccountPrincipalState::SignedIn(bob));
    assert_eq!((mac.here(), mac.device()), (Vec::new(), None));
    assert_eq!(mac.place(), None, "nobody else is shown it");
    assert!(!mac.holds_records());
    mac.is(AccountPrincipalState::SignedIn(mac.ana.clone()));
    assert_eq!(mac.here(), [drive()], "it waited for them");
    let (quit, follower) = mac.follows();
    until("the records come back by themselves", || {
        mac.holds_records()
    })
    .await;
    let _ = quit.send(true);
    follower.await.expect("the follower ends");

    assert_eq!(
        mac.words(),
        words,
        "and no record was written for any of it"
    );
    forget_preview_state(&mac.hq, &mac.store, mac.dir.path(), false).expect("forgets");
    assert_eq!((mac.here(), mac.device()), (Vec::new(), None));
    assert!(!mac.holds_records());
    mac.hq.shutdown().await;
}

/// The pairing an older keeper left does not say whose it is. The server is asked at once,
/// so what ran yesterday runs today, and until it answers the drive is shown as waiting:
/// nothing runs by a pairing that may be somebody else's, and nothing is lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_older_keepers_drives_go_on_once_the_server_says_whose_they_are() {
    let hub = Hub::checking_settings();
    transcribes_notes(&hub, CLIENT);
    let server = Discovers::opening(ACTOR, CLIENT, DOMAIN);
    let mac = opens(hub.clone(), true, false, &server).await;
    let (quit, follower) = mac.follows();
    until("the first look", || mac.place() == Some(Place::On)).await;
    assert_eq!((mac.here(), mac.device()), (Vec::new(), None));
    let rows = mac.rows().0;
    assert_eq!((rows[0].1, rows[0].3.as_str()), (false, WAITS_FOR_ACCOUNT));
    until("the server is asked", || server.attest_calls() == 1).await;
    let _ = quit.send(true);
    follower.await.expect("the follower ends");
    mac.hq.shutdown().await;

    let server = Discovers::opening(ACTOR, CLIENT, DOMAIN);
    server.vouch();
    let mac = opens(hub, true, false, &server).await;
    let (quit, follower) = mac.follows();
    until("it goes on by itself", || !mac.here().is_empty()).await;
    until("with the records", || mac.holds_records()).await;
    assert_eq!(mac.device().as_deref(), Some(THIS_MAC));
    assert_eq!(server.attest_calls(), 1);
    assert_eq!(mac.opt_in(), None, "nobody was asked");
    let _ = quit.send(true);
    follower.await.expect("the follower ends");
    mac.hq.shutdown().await;
}

/// Turned on at another device, the drive is that one's, also for a person without the
/// preview, and the preview says so here instead of what the list remembers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_preview_says_when_another_device_took_the_drive() {
    let hub = Hub::checking_settings();
    transcribes_notes(&hub, CLIENT);
    let mac = mac(hub.clone(), true).await;
    let (quit, follower) = mac.follows();
    until("the first look", || !mac.here().is_empty()).await;
    assert!(mac.rows().0[0].1);

    let (source, studio) = hub.source(DOMAIN, ACTOR, "studio.1");
    let this = ThisDevice {
        device_id: STUDIO.to_owned(),
        name: "studio".to_owned(),
        class: "desktop".to_owned(),
        platform: std::env::consts::OS.to_owned(),
        version: "0.14.0".to_owned(),
        machine: Some("b".repeat(64)),
    };
    let _ = moved::link(source.clone(), &this, 3).expect("link");
    studio.sync_now();
    let bound = moved::link(source, &this, 3).expect("bind");
    let (settings, _) = bound.expect("granted");
    transcriber::say(&settings, &drive(), true, 4).expect("said");
    studio.sync_now();
    mac.sync();

    let rows = mac.rows().0;
    let name = "studio".to_owned();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].1, &rows[0].2),
        (false, &ArrivalsOnAccount::AnotherDevice { name })
    );
    let _ = quit.send(true);
    follower.await.expect("the follower ends");
    mac.hq.shutdown().await;
}

/// What the replicas themselves go by: the person's records stay until the look was taken,
/// whoever is signed in, and then for the list's person alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_replicas_keep_the_records_for_the_look_and_then_for_the_list() {
    use keeper_replica::UnitExclusionPolicy as _;

    let mac = mac(Hub::checking_settings(), false).await;
    let hq = Arc::new(std::sync::OnceLock::new());
    let _ = hq.set(Arc::downgrade(&mac.hq));
    let policy = DaemonConsentPolicy {
        data_dir: mac.dir.path().to_path_buf(),
        subject_reader: Arc::clone(&mac.reader),
        hq,
        arrivals: crate::arrivals_here::Watch::default(),
    };
    let ana = AccountPrincipalState::SignedIn(mac.ana.clone());
    let bob = crate::state::preview_subject_hash("https://id.example", "bob");
    let bob = AccountPrincipalState::SignedIn(bob);
    let holds = |who: &AccountPrincipalState| {
        mac.is(who.clone());
        policy.excluded_scope_keys().is_empty()
    };

    assert_eq!(mac.store.arrivals_here(), Ok(Kept::NotYet));
    assert!(holds(&ana) && holds(&AccountPrincipalState::SignedOut));
    let shut = crate::state::test_shut::shut(mac.dir.path());
    assert!(!holds(&ana), "not while the store is locked");
    drop(shut);

    let list = |drives: ArrivalsHere| mac.store.set_arrivals_here(&drives).expect("kept");
    list(ArrivalsHere::default());
    assert!(!holds(&ana), "nothing was transcribed here");
    let on = ArrivalsHere::default().after(&mac.ana, ACTOR, &drive(), Some(Place::On));
    list(on);
    assert!(holds(&ana));
    assert!(!holds(&bob) && !holds(&AccountPrincipalState::SignedOut));

    list(ArrivalsHere::default());
    mac.is(ana.clone());
    mac.agrees_to_the_preview(true);
    assert!(holds(&ana), "by the preview, as before");
    assert!(!holds(&bob));
    mac.hq.shutdown().await;
}

/// A device set up anew takes over its old record when its person agrees to the preview,
/// and that record says it transcribes. It does not, until they say so on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agreeing_to_the_preview_starts_nothing() {
    let hub = Hub::checking_settings();
    transcribes_notes(&hub, "before.1");
    let mac = mac(hub, false).await;
    let words = mac.words();

    mac.agrees_to_the_preview(true);
    let OptInBindStatus::Bound {
        device_id,
        adopted_from,
        ..
    } = mac.binds()
    else {
        panic!("not bound");
    };
    assert_eq!(device_id, THIS_MAC, "it took over its record");
    assert_eq!(adopted_from.as_deref(), Some("before.1"));

    assert!(mac.here().is_empty());
    let (rows, table) = mac.rows();
    assert_eq!(
        rows,
        [(
            "notes".to_owned(),
            false,
            ArrivalsOnAccount::ThisDevice,
            "Nothing: it stays off until you turn it on on this device.".to_owned()
        )]
    );
    assert!(
        table.contains("notes: now off; on the account: this device;"),
        "{table}"
    );
    assert!(!table.contains("roles:drive:files:"), "{table}");
    assert_eq!(mac.words(), words);

    let says = |on| {
        keep_arrivals_word(
            &mac.hq,
            &mac.store,
            Some(&mac.reader),
            &device_id,
            &drive(),
            on,
            || Ok(()),
        )
        .expect("the switch");
    };
    says(true);
    assert_eq!(mac.here(), [drive()]);
    assert!(mac.rows().0[0].1);
    says(false);
    assert!(mac.here().is_empty());
    mac.hq.shutdown().await;
}

/// A new device whose account names nobody: agreeing to the preview names nobody either,
/// so no laptop begins beside a server that transcribes the drive already. The preview
/// says that nothing is transcribed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agreeing_to_the_preview_names_no_device() {
    let mac = mac(Hub::checking_settings(), false).await;
    let nothing = |account| {
        [(
            String::new(),
            false,
            account,
            "Nothing: it stays off until you turn it on.".to_owned(),
        )]
    };
    let undecided = mac.rows().0;
    assert_eq!((undecided.len(), undecided[0].1), (1, false));
    assert!(undecided[0].3.starts_with("Not known yet"), "{undecided:?}");

    mac.agrees_to_the_preview(true);
    assert!(matches!(mac.binds(), OptInBindStatus::Bound { .. }));
    assert_eq!(mac.rows().0, nothing(ArrivalsOnAccount::Nobody));
    assert!(mac.here().is_empty());
    assert_eq!(mac.words(), Vec::<Value>::new());
    assert!(matches!(mac.store.arrivals_here(), Ok(Kept::List(_))));
    mac.hq.shutdown().await;
}

/// The switch takes the account and nothing more: turned on by a person who never agreed
/// to the preview, it asks for their records, writes this device's own and runs. Nothing
/// of the preview begins with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_switch_needs_no_preview() {
    let mac = mac(Hub::checking_settings(), false).await;
    let (quit, follower) = mac.follows();
    assert!(arrivals_can_be_asked(&mac.hq, Some(&mac.reader)));
    assert_eq!(mac.place(), None);

    mac.turns(true);
    until("this device's record", || !mac.here().is_empty()).await;
    assert_eq!(mac.here(), [drive()]);
    let device = mac.device().expect("known to the account now");
    mac.sync();
    let words = mac.words();
    assert_eq!(words.len(), 1);
    assert_eq!(words[0][0], json!(device));
    assert!(words[0][2].to_string().contains("true"), "{words:?}");
    assert_eq!(
        mac.hub.rows(VALUES).len(),
        1,
        "no other setting was written"
    );

    assert_eq!(mac.opt_in(), None);
    let (rows, table) = mac.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].2, ArrivalsOnAccount::ThisDevice);
    assert!(
        table.contains("ACCOUNT STATE UNKNOWN"),
        "the rest stays shut"
    );
    keep_arrivals_word(
        &mac.hq,
        &mac.store,
        Some(&mac.reader),
        &device,
        &drive(),
        false,
        || Ok(()),
    )
    .expect("the switch");
    until("the records go", || !mac.holds_records()).await;
    assert!(mac.here().is_empty());
    let _ = quit.send(true);
    follower.await.expect("the follower ends");
    mac.hq.shutdown().await;
}

/// Without the records a person cannot be told beforehand that another of their devices
/// has the drive. They are told then, and that device keeps it until they insist.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_switch_takes_nothing_from_another_device_unasked() {
    let hub = Hub::checking_settings();
    named_for_notes(&hub, "studio.1", STUDIO, "studio", "b".repeat(64));
    let mac = mac(hub, false).await;
    let words = mac.words();
    let (quit, follower) = mac.follows();

    mac.turns(true);
    let name = "studio".to_owned();
    let there = Some(Place::Elsewhere { name });
    until("the other device's name", || mac.place() == there).await;
    mac.sync();
    assert!(mac.here().is_empty());
    assert_eq!(mac.words(), words, "studio still has it");

    mac.turns(true);
    until("this device's record", || !mac.here().is_empty()).await;
    mac.sync();
    assert_eq!(mac.words().len(), 2);
    let _ = quit.send(true);
    follower.await.expect("the follower ends");
    mac.hq.shutdown().await;
}

/// A device paired by a code while somebody is signed in to an account, as keeper itself
/// has them do where the server does not take that sign-in: what arrives goes by the
/// pairing, as it did before, and the switch works. A sign-in taken later for the same
/// actor finds the list as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_paired_by_a_code_goes_on_for_its_actor() {
    let hub = Hub::checking_settings();
    transcribes_notes(&hub, CLIENT);
    let server = Discovers::opening(ACTOR, CLIENT, DOMAIN);
    let mac = paired(hub, true, false, None, &server).await;
    let (quit, follower) = mac.follows();
    until("the first look", || !mac.here().is_empty()).await;
    assert!(arrivals_can_be_asked(&mac.hq, Some(&mac.reader)));
    assert_eq!(mac.device().as_deref(), Some(THIS_MAC));
    assert!(mac.holds_records());
    assert!(
        mac.rows().1.contains("ACCOUNT STATE UNKNOWN"),
        "no preview comes with it"
    );

    forget_preview_state(&mac.hq, &mac.store, mac.dir.path(), true).expect("signs out");
    mac.is(AccountPrincipalState::SignedOut);
    assert!(mac.here().is_empty());
    mac.is(AccountPrincipalState::SignedIn(mac.ana.clone()));
    assert_eq!(mac.here(), [drive()]);
    let _ = quit.send(true);
    follower.await.expect("the follower ends");

    let Ok(Kept::List(coded)) = mac.store.arrivals_here() else {
        panic!("a list");
    };
    mac.hq.shutdown().await;
    let hub = Hub::checking_settings();
    transcribes_notes(&hub, CLIENT);
    let signed_in = self::mac(hub, true).await;
    signed_in.store.set_arrivals_here(&coded).expect("kept");
    assert!(signed_in.here().is_empty(), "not known to be theirs yet");
    let (quit, follower) = signed_in.follows();
    until("it goes along", || !signed_in.here().is_empty()).await;
    let _ = quit.send(true);
    follower.await.expect("the follower ends");
    signed_in.hq.shutdown().await;
}

/// A device signed in by the account and then paired anew by a code is still the same
/// actor's: what it transcribes goes on. Not where the drives are another server's, though
/// the actor there has the same name.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_list_goes_along_when_its_actor_pairs_anew_by_a_code() {
    for elsewhere in [false, true] {
        let hub = Hub::checking_settings();
        transcribes_notes(&hub, CLIENT);
        let server = Discovers::opening(ACTOR, CLIENT, DOMAIN);
        let mac = paired(hub, true, false, None, &server).await;
        let reference = if elsewhere {
            FilesRef::new("https://other.example", DOMAIN, "notes").to_string()
        } else {
            drive()
        };
        let signed_in = ArrivalsHere::default().after(&mac.ana, ACTOR, &reference, Some(Place::On));
        mac.store.set_arrivals_here(&signed_in).expect("kept");
        let (quit, follower) = mac.follows();
        if elsewhere {
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(mac.store.arrivals_here(), Ok(Kept::List(signed_in)));
            assert!(mac.here().is_empty());
        } else {
            until("it goes along", || mac.here() == [drive()]).await;
        }
        let _ = quit.send(true);
        follower.await.expect("the follower ends");
        mac.hq.shutdown().await;
    }
}

/// A drive is on only where both this device's list and the person's records say so. A
/// record that is refused turns nothing on, and nothing off.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_record_changes_nothing_here() {
    let mac = mac(Hub::checking_settings(), false).await;
    let (quit, follower) = mac.follows();
    until("the first look", || {
        matches!(mac.store.arrivals_here(), Ok(Kept::List(_)))
    })
    .await;
    let turns = |on: bool, said: Result<(), String>| {
        let was = std::cell::Cell::new(None);
        let answer = keep_arrivals_word(
            &mac.hq,
            &mac.store,
            Some(&mac.reader),
            THIS_MAC,
            &drive(),
            on,
            || {
                was.set(Some(mac.here().len()));
                said
            },
        );
        (answer, was.get().expect("the record is written"))
    };
    let refused = || Err("refused".to_owned());
    assert_eq!(turns(true, refused()), (refused(), 1), "listed before it");
    assert!(mac.here().is_empty());
    assert_eq!(turns(true, Ok(())), (Ok(()), 1));
    assert_eq!(
        turns(false, refused()),
        (refused(), 1),
        "listed until after it"
    );
    assert_eq!(mac.here(), [drive()]);
    assert_eq!(turns(false, Ok(())), (Ok(()), 1));
    assert!(mac.here().is_empty());
    let _ = quit.send(true);
    follower.await.expect("the follower ends");
    mac.hq.shutdown().await;
}

/// Records an older keeper asked for are on their way, as after a change of their tables:
/// signing out leaves them, agreeing to the preview binds nothing before them, and once
/// they are here this device goes on with what it did.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn records_on_their_way_are_waited_for() {
    let hub = Hub::checking_settings();
    transcribes_notes(&hub, CLIENT);
    let mac = mac(hub, false).await;
    let unit = Unit::of("settings_owner", ACTOR);
    let link = mac.hq.domain_link(DOMAIN).expect("linked");
    let replica = Arc::clone(&link.source.replica);
    replica.subscribe(unit.clone()).expect("asked for before");
    let awaited = || replica.awaited(&unit).expect("answers");
    assert!(awaited());

    forget_preview_state(&mac.hq, &mac.store, mac.dir.path(), true).expect("signs out");
    assert!(awaited(), "still on their way");
    assert_eq!(mac.store.arrivals_here(), Ok(Kept::NotYet));
    let ask = OptInAsk {
        enabled: true,
        machine: Some(machine()),
        subject: Some(mac.ana.clone()),
    };
    let path = mac.dir.path();
    let answer = set_opt_in(&mac.hq, &mac.store, path, ask, 100, Some(&mac.reader));
    let status = answer.expect("agreed").status;
    assert!(matches!(status, OptInBindStatus::WaitingForGrant { .. }));
    mac.sync();
    assert!(matches!(mac.binds(), OptInBindStatus::Bound { .. }));
    assert_eq!(mac.here(), [drive()], "what it did until now");
    mac.hq.shutdown().await;
}

/// Nobody turns it on for somebody else: not while signed out, and not on a pairing that
/// is another person's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_switch_is_its_persons_alone() {
    let mac = mac(Hub::checking_settings(), false).await;
    let bob = crate::state::preview_subject_hash("https://id.example", "bob");
    for who in [
        AccountPrincipalState::SignedOut,
        AccountPrincipalState::SignedIn(bob),
        AccountPrincipalState::NoAccountConfigured,
    ] {
        mac.is(who.clone());
        let reader = Some(&mac.reader);
        assert_eq!(signed_out(reader), who == AccountPrincipalState::SignedOut);
        assert!(!arrivals_can_be_asked(&mac.hq, reader), "{who:?}");
        assert!(mac.here().is_empty());
        let path = mac.dir.path();
        ask_for_arrivals(&mac.hq, &mac.store, path, reader, &drive(), true, None, 1)
            .expect_err("refused");
        assert!(!mac.holds_records());
    }
    mac.is(AccountPrincipalState::SignedIn(mac.ana.clone()));
    assert_eq!(mac.place(), None);
    mac.hq.shutdown().await;
}

/// Whoever signs in again keeps their own consent; somebody else's goes. `keeperd` tells
/// the two apart, since the store is its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_consent_is_told_apart_by_whose_it_is() {
    let mac = mac(Hub::checking_settings(), false).await;
    let bob = crate::state::preview_subject_hash("https://id.example", "bob");
    let another = |subject: &str| consent_of_another(&mac.store, subject).expect("read");
    assert!(!another(&mac.ana), "nobody consented");
    mac.agrees_to_the_preview(true);
    assert!(!another(&mac.ana));
    assert!(another(&bob));
    mac.agrees_to_the_preview(false);
    assert!(!another(&bob), "nothing is consented to any more");
    mac.hq.shutdown().await;
}
