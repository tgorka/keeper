//! How long a drive keeps old versions, seen and changed (graph-modules E09 S5):
//! between two devices and the server in memory.

use std::path::Path;
use std::sync::Arc;

use keeper_files_api::retention::{Layer, Scope};
use keeper_ports::{Rejection, Replica, Source, Unit};
use keeper_settings::old_versions::{change, read, OldVersionsKeepVm, OldVersionsSettingVm};
use keeper_settings::publish::{send_waiting, Target};
use keeper_settings_api::versions::{parse, render, VERSIONS_KEY};
use keeper_settings_api::write::DomainKind;
use keeper_testkit::hub::{Hub, HubReplica};
use serde_json::{json, Map, Value};

const MEDIA_90: &str = "version = 1\nkeep_days = 90\nscope = \"media\"\n";

fn keep(keep_days: u32, scope: Scope) -> OldVersionsKeepVm {
    OldVersionsKeepVm { keep_days, scope }
}

fn target<'a>(source: &'a Source, kind: DomainKind, waiting: &'a Path) -> Target<'a> {
    Target {
        source,
        kind,
        delegated: &[],
        domains: &["own", "crew", "makidrive"],
        removed: false,
        waiting,
    }
}

fn document(domain: &str, text: &str) -> Map<String, Value> {
    let row = json!({
        "key": VERSIONS_KEY, "dir": domain, "value": json!(text).to_string(), "value_blob": null,
        "revision": 1, "issuer": "admin", "updated_at_ms": 1, "author_actor": "admin",
        "author_client": "admin",
    });
    match row {
        Value::Object(row) => row,
        _ => unreachable!("an object literal"),
    }
}

/// A device of the domain `name`, whose directory unit it holds.
struct Device {
    source: Source,
    replica: Arc<HubReplica>,
    waiting: tempfile::TempDir,
    kind: DomainKind,
}

impl Device {
    fn new(hub: &Hub, name: &str, client: &str, kind: DomainKind) -> Self {
        let (source, replica) = hub.source(name, "ana", client);
        let unit = Unit::of("dir", name);
        replica.subscribe(unit).expect("a unit");
        let device = Self {
            source,
            replica,
            waiting: tempfile::tempdir().expect("a directory"),
            kind,
        };
        device.sync();
        device
    }

    fn sync(&self) {
        Replica::sync_now(self.replica.as_ref());
    }

    fn change(
        &self,
        general: Option<&Self>,
        was: Option<OldVersionsKeepVm>,
        keep: OldVersionsKeepVm,
    ) -> Option<String> {
        let to = target(&self.source, self.kind, self.waiting.path());
        let general = general.map(|general| general.source.replica.as_ref());
        change(&to, general, was, keep, 7).expect("answers")
    }

    fn vm(&self, general: Option<&Self>) -> OldVersionsSettingVm {
        let to = target(&self.source, self.kind, self.waiting.path());
        let general = general.map(|general| general.source.replica.as_ref());
        read(&to, "Mine", general).expect("reads")
    }
}

/// The server's document of `hub`'s domain.
fn stored(hub: &Hub) -> Option<String> {
    let rows = hub.rows("config_values");
    let row = rows.iter().find(|row| row["key"] == VERSIONS_KEY)?;
    serde_json::from_str(row["value"].as_str()?).ok()
}

/// E09-REQ-22: a drive with its own document, one that goes by the general one,
/// and one with none; the general domain's own is its operator's, shown and
/// never written.
#[test]
fn each_layer_is_named_and_the_general_one_is_only_shown() {
    let (own, crew, everyone) = (Hub::new(), Hub::new(), Hub::new());
    everyone.put("config_values", document("makidrive", MEDIA_90));
    let general = Device::new(&everyone, "makidrive", "ana.1", DomainKind::General);
    own.put(
        "config_values",
        document("own", "version = 1\nkeep_days = 30\nscope = \"all\"\n"),
    );
    let own = Device::new(&own, "own", "ana.1", DomainKind::Personal);
    let crew = Device::new(&crew, "crew", "ana.1", DomainKind::Group);
    let said = |vm: OldVersionsSettingVm| (vm.layer, vm.keeps, vm.fixed);
    let theirs = Some(keep(30, Scope::All));
    assert_eq!(
        said(own.vm(Some(&general))),
        (Some(Layer::Drive), theirs, None)
    );
    let default = Some(keep(90, Scope::Media));
    assert_eq!(
        said(crew.vm(Some(&general))),
        (Some(Layer::General), default, None)
    );
    let none = crew.vm(None);
    assert_eq!((none.layer, none.keeps, none.known), (None, None, true));
    assert_eq!(none.offered, keep(90, Scope::Media));
    assert_eq!(none.choices, [0, 30, 90, 180, 365]);

    let fixed = general.vm(None).fixed.expect("it is fixed");
    assert!(fixed.contains("Only the operator"), "{fixed}");
    let refused = general.change(None, default, keep(0, Scope::Media));
    assert_eq!(refused, Some(fixed));
    assert_eq!(stored(&everyone).as_deref(), Some(MEDIA_90));
}

/// E09-REQ-22: the owner's change is the drive's own document, whole, on every
/// device; the general domain's stays as it was.
#[test]
fn the_owners_change_is_the_drives_own_document() {
    let (hub, everyone) = (Hub::new(), Hub::new());
    everyone.put("config_values", document("makidrive", MEDIA_90));
    let general = Device::new(&everyone, "makidrive", "ana.1", DomainKind::General);
    let one = Device::new(&hub, "own", "ana.1", DomainKind::Personal);
    let two = Device::new(&hub, "own", "ana.2", DomainKind::Personal);
    let default = Some(keep(90, Scope::Media));
    assert_eq!(
        one.change(Some(&general), default, keep(180, Scope::Media)),
        None
    );
    let text = stored(&hub).expect("a document");
    assert_eq!(text, "version = 1\nkeep_days = 180\nscope = \"media\"\n");
    assert_eq!(render(&parse(&text).expect("the contract's")), text);
    two.sync();
    let there = two.vm(Some(&general));
    assert_eq!(there.layer, Some(Layer::Drive));
    assert_eq!(there.keeps, Some(keep(180, Scope::Media)));
    assert_eq!(stored(&everyone).as_deref(), Some(MEDIA_90));
}

/// What another device changed meanwhile is not written over, and days the
/// contract does not have are not written at all.
#[test]
fn a_change_over_another_setting_than_was_shown_writes_nothing() {
    let hub = Hub::new();
    let one = Device::new(&hub, "own", "ana.1", DomainKind::Personal);
    let two = Device::new(&hub, "own", "ana.2", DomainKind::Personal);
    assert_eq!(one.change(None, None, keep(365, Scope::Media)), None);
    two.sync();
    let said = two.change(None, None, keep(30, Scope::All));
    assert!(said.expect("a reason").contains("changed elsewhere first"));
    let now = Some(keep(365, Scope::Media));
    let said = two.change(None, now, keep(45, Scope::Media));
    assert!(said.expect("a reason").contains("30, 90, 180 or 365"));
    assert_eq!(two.vm(None).keeps, now);
    assert!(stored(&hub).expect("a document").contains("365"));
}

/// A document this keeper cannot read is of a newer one: it is not written over.
#[test]
fn a_document_that_does_not_read_is_left_alone() {
    let hub = Hub::new();
    let newer = "version = 2\nkeep = \"a while\"\n";
    hub.put("config_values", document("own", newer));
    let own = Device::new(&hub, "own", "ana.1", DomainKind::Personal);
    let vm = own.vm(None);
    assert_eq!(
        (vm.layer, vm.keeps, vm.known, vm.again),
        (Some(Layer::Drive), None, false, false)
    );
    let fixed = vm.fixed.expect("why");
    assert!(fixed.contains("cannot read"), "{fixed}");
    assert_eq!(own.change(None, None, keep(30, Scope::Media)), Some(fixed));
    assert_eq!(stored(&hub).as_deref(), Some(newer));

    // The organisation's: what it says is not known, and the owner may write
    // their own over it.
    let (crew, everyone) = (Hub::new(), Hub::new());
    everyone.put("config_values", document("makidrive", newer));
    let general = Device::new(&everyone, "makidrive", "ana.1", DomainKind::General);
    let crew = Device::new(&crew, "crew", "ana.1", DomainKind::Group);
    let vm = crew.vm(Some(&general));
    assert_eq!(
        (vm.layer, vm.keeps, vm.known, vm.fixed),
        (Some(Layer::General), None, false, None)
    );
}

/// Whose drive a group's is the server says: from its refusal on the setting is
/// only shown, with who may change it, and the next change that is taken opens
/// it again.
#[test]
fn a_member_who_is_no_owner_is_shown_who_may_change_it() {
    let hub = Hub::new();
    let device = Device::new(&hub, "crew", "ana.1", DomainKind::Group);
    assert_eq!(device.vm(None).fixed, None);
    let code = "config.writer_refused";
    // The one of 30 days, that is: they are made an owner after it.
    hub.refuse_writes(
        "config_values",
        "keep_days = 30",
        Rejection::new(code, code),
    );
    assert_eq!(device.change(None, None, keep(30, Scope::Media)), None);
    device.sync();
    let vm = device.vm(None);
    let fixed = vm.fixed.expect("a reason");
    assert!(fixed.contains("Only an owner of this drive"), "{fixed}");
    assert_eq!((vm.again, vm.said, vm.keeps), (true, None, None));
    assert_eq!(stored(&hub), None);

    // They became one.
    let retried = device.change(None, None, keep(90, Scope::Media));
    device.sync();
    assert_eq!(retried, None);
    let vm = device.vm(None);
    assert_eq!((vm.fixed, vm.again), (None, false));
    assert_eq!(vm.keeps, Some(keep(90, Scope::Media)));
}

/// Without a link it waits, and is written once there is one.
#[test]
fn a_change_made_offline_waits() {
    let hub = Hub::new();
    let device = Device::new(&hub, "own", "ana.1", DomainKind::Personal);
    device.replica.set_online(false);
    assert_eq!(device.change(None, None, keep(90, Scope::Media)), None);
    let vm = device.vm(None);
    assert_eq!(vm.keeps, Some(keep(90, Scope::Media)), "it is shown");
    assert!(vm.waits, "the server goes by the setting before it");
    let said = vm.said.expect("it waits");
    assert_eq!(said, "Waiting. It is saved when this device is online.");
    assert_eq!(stored(&hub), None);
    device.replica.set_online(true);
    device.sync();
    send_waiting(&device.source, device.waiting.path(), 8).expect("sent");
    device.sync();
    assert_eq!(stored(&hub).as_deref(), Some(MEDIA_90));
    let vm = device.vm(None);
    assert_eq!((vm.said, vm.waits), (None, false));
}

/// Before the organisation's documents are here nobody knows what a drive goes
/// by, so nothing begins with it.
#[test]
fn nothing_is_changed_before_the_general_documents_are_here() {
    let (hub, everyone) = (Hub::new(), Hub::new());
    let own = Device::new(&hub, "own", "ana.1", DomainKind::Personal);
    let (general, _) = everyone.source("makidrive", "ana", "ana.1");
    let to = target(&own.source, own.kind, own.waiting.path());
    let general = Some(general.replica.as_ref());
    let vm = read(&to, "Mine", general).expect("reads");
    assert_eq!((vm.layer, vm.keeps, vm.known), (None, None, false));
    let fixed = vm.fixed;
    assert!(fixed
        .as_deref()
        .is_some_and(|why| why.contains("not on this device yet")));
    let said = change(&to, general, None, keep(90, Scope::Media), 7);
    assert_eq!(said.expect("answers"), fixed);
    assert!(hub.rows("config_values").is_empty());
}
