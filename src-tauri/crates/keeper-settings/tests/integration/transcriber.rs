//! Which one of a person's devices transcribes for a drive (D-73), held to a hub whose
//! server checks every `settings_values` write as keeper-hq's does: a device writes
//! only its own record.

use std::collections::BTreeMap;
use std::sync::Arc;

use keeper_ports::Replica as _;
use keeper_settings::device::ThisDevice;
use keeper_settings::records::{Settings, Written};
use keeper_settings::{moved, transcriber};
use keeper_settings_api::record::Device;
use keeper_testkit::hub::{Hub, HubReplica};

const DRIVE: &str = "files:https://hq.example/alpha/alpha";
const OTHER: &str = "files:https://hq.example/alpha/second";

struct Mac {
    settings: Settings,
    id: String,
    replica: Arc<HubReplica>,
}

fn mac(hub: &Hub, name: &str, id: &str, fingerprint: char) -> Mac {
    let (source, replica) = hub.source("ana", "ana", &format!("{name}.1"));
    let this = ThisDevice {
        device_id: id.to_owned(),
        name: name.to_owned(),
        class: "desktop".to_owned(),
        platform: "macos".to_owned(),
        version: "0.14.0".to_owned(),
        machine: Some(String::from(fingerprint).repeat(64)),
    };
    assert!(moved::link(source.clone(), &this, 1)
        .expect("subscribe")
        .is_none());
    replica.sync_now();
    let (settings, bound) = moved::link(source, &this, 1)
        .expect("bind")
        .expect("granted");
    replica.sync_now();
    Mac {
        settings,
        id: bound.device_id,
        replica,
    }
}

impl Mac {
    fn says(&self, transcribes: bool, now_ms: i64) -> Written {
        transcriber::say(&self.settings, DRIVE, transcribes, now_ms).expect("a word")
    }

    fn finds(&self, drive: &str) -> Option<String> {
        self.replica.sync_now();
        let mut words = transcriber::words(&self.settings).expect("words");
        let words = words.remove(drive).unwrap_or_default();
        transcriber::named(&words).map(str::to_owned)
    }
}

fn two() -> (Mac, Mac) {
    let hub = Hub::checking_settings();
    (
        mac(&hub, "desk", "01JDESK0000000000000000000", 'a'),
        mac(&hub, "lap", "01JLAP00000000000000000000", 'b'),
    )
}

/// E13-REQ-04: both know the same one, and it is the one a person chose last.
#[test]
fn the_same_drive_on_two_macs_has_one_that_transcribes() {
    let (desk, lap) = two();
    assert!(transcriber::known(&desk.settings).expect("known"));
    assert_eq!((desk.finds(DRIVE), lap.finds(DRIVE)), (None, None));

    assert!(matches!(desk.says(true, 100), Written::Committed(_)));
    assert_eq!(desk.finds(DRIVE), Some(desk.id.clone()));
    assert_eq!(lap.finds(DRIVE), Some(desk.id.clone()));
    assert_eq!(lap.finds(OTHER), None, "one drive's word is no other's");

    // The laptop's clock is behind, and it was turned on later all the same.
    assert!(matches!(lap.says(true, 50), Written::Committed(_)));
    assert_eq!(desk.finds(DRIVE), Some(lap.id.clone()));
    assert_eq!(lap.finds(DRIVE), Some(lap.id.clone()));
}

/// Turned off, it is nobody's, and not again the one's that had it before.
#[test]
fn turning_one_off_gives_the_role_to_nobody() {
    let (desk, lap) = two();
    desk.says(true, 100);
    lap.finds(DRIVE);
    lap.says(true, 200);
    // It has the role no more, so its *no* says nothing.
    assert_eq!(desk.finds(DRIVE), Some(lap.id.clone()));
    assert_eq!(desk.says(false, 300), Written::Unchanged);
    assert_eq!(lap.says(true, 300), Written::Unchanged);
    assert_eq!(lap.finds(DRIVE), Some(lap.id.clone()));

    assert!(matches!(lap.says(false, 400), Written::Committed(_)));
    assert_eq!((desk.finds(DRIVE), lap.finds(DRIVE)), (None, None));
}

/// Both turned on while neither could hear the other: once they can, one has it.
#[test]
fn two_that_spoke_apart_agree_once_they_meet() {
    let (desk, lap) = two();
    desk.replica.set_online(false);
    lap.replica.set_online(false);
    desk.says(true, 100);
    lap.says(true, 100);
    desk.replica.set_online(true);
    lap.replica.set_online(true);
    desk.replica.sync_now();
    lap.replica.sync_now();
    let one = desk.finds(DRIVE);
    assert!(one.is_some());
    assert_eq!(one, lap.finds(DRIVE));
}

/// Each sync brings the roles gathered from a device into line, and none of that takes
/// away what a person said.
#[test]
fn a_sync_of_the_other_roles_leaves_the_word() {
    let (desk, lap) = two();
    desk.says(true, 100);
    let device = Device::Device(desk.id.clone());
    let git = "roles:drive:https://git.example.org/ana/notes#main".to_owned();
    let gathered = BTreeMap::from([(git, "{\"name\":\"notes\"}".to_owned())]);
    for (wanted, changes) in [(gathered, (1, 0)), (BTreeMap::new(), (0, 1))] {
        let made = moved::converge(&desk.settings, &device, "roles:drive:", &wanted, 200);
        assert_eq!(made.expect("roles"), changes);
        assert_eq!(lap.finds(DRIVE), Some(desk.id.clone()));
    }
}
