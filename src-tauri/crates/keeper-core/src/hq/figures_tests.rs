//! What is heard of the figures the person's devices share (graph-modules E05
//! S3, D-91). `alpha` is the person's own drive, on a clock that is paused.
use super::*;
use crate::hq::figures::OwnDrive;
use crate::hq::vm::{DeviceFiguresVm, HqSharing};
use keeper_accounts_api::DomainKind::{Group, Personal};
use keeper_ports::{Peer, ReplicaError};
use serde_json::{json, Map};

const KEY: &str = "dir:alpha";

fn figures(at_ms: i64) -> DeviceFiguresVm {
    DeviceFiguresVm {
        at_ms,
        cpu_percent: Some(12.5),
        memory_used_bytes: Some(8),
        memory_total_bytes: Some(16),
        disk_free_bytes: None,
        disk_total_bytes: None,
        keeper_cpu_percent: Some(1.0),
        keeper_memory_bytes: Some(4),
    }
}

fn peer(actor: &str, client: &str, doc: Value) -> Peer {
    Peer {
        actor_id: actor.to_owned(),
        client_id: client.to_owned(),
        doc,
    }
}

/// The rows of `drive`'s directory: its people, and three devices of ana's.
fn rows(drive: &str, people: &[&str]) -> Vec<Map<String, Value>> {
    let person = |id: &&str| json!({"id": id, "kind": "person", "display_name": id, "dir": drive});
    let device = |id: &str| json!({"id": id, "kind": "device", "name": id, "created_at_ms": 1});
    let people = people.iter().map(person);
    let rows = people.chain(["ana.1", "ana.2", "ana.3"].map(device));
    rows.filter_map(|row| row.as_object().cloned()).collect()
}

/// More frames than looks: each is seen, and the last one is not missed.
#[tokio::test(start_paused = true)]
async fn the_last_of_many_frames_is_heard() {
    let (hq, alpha, _world) = linked_to("alpha", Personal, &["ana"]).await;
    for at in 1..=30 {
        alpha.set_peers(KEY, vec![peer("ana", "ana.2", figures(at).document())]);
        tokio::time::sleep(Duration::from_millis(330)).await;
    }
    let last = (HqSharing::Shares, Some(figures(30)));
    status_until(&hq, "the last figures", |s| shares(s, "ana.2") == last).await;
}

/// ana's device `ana.1`, linked to `drive`, whose people are `people`; who is
/// present there has reached it.
async fn linked_to(
    drive: &'static str,
    kind: keeper_accounts_api::DomainKind,
    people: &[&str],
) -> (Arc<Hq>, Arc<FakeReplica>, World) {
    let world = World::new();
    world.paired("https://hq.example.org", &[drive]);
    *lock(&world.routes.discovery) = Some(Ok(described(&[entry(drive, kind)])));
    let hq = world.hq();
    hq.start().await.expect("starts");
    until("the drive is linked", || {
        world.live(drive).iter().any(|r| r.spec.link.is_some())
    })
    .await;
    let replica = world.live(drive).pop().expect("the linked replica");
    replica.replicate(rows(drive, people));
    replica.set(LinkState::Connected);
    replica.set_presence_known(true);
    status_until(&hq, "the devices", |s| s.devices.len() >= 3).await;
    (hq, replica, world)
}

fn shares(status: &HqStatusVm, client: &str) -> (HqSharing, Option<DeviceFiguresVm>) {
    let device = status.devices.iter().find(|d| d.client_id == client);
    let device = device.expect("a device");
    (device.sharing, device.figures.clone())
}

/// E05-REQ-09, E05-REQ-10: figures stand on the device whose client id told
/// them. One that never told shares nothing, one of version 99 has none and
/// fails nothing, and one that is gone or not heard has none either.
#[tokio::test(start_paused = true)]
async fn a_device_has_the_figures_it_tells_now_and_no_other() {
    let (hq, alpha, _world) = linked_to("alpha", Personal, &["ana"]).await;
    let nothing = (HqSharing::Nothing, None);
    status_until(&hq, "heard", |s| shares(s, "ana.2") == nothing).await;

    let mut newer = figures(7).document();
    newer["v"] = json!(99);
    alpha.set_peers(
        KEY,
        vec![
            peer("ana", "ana.2", figures(7).document()),
            peer("ana", "ana.3", newer),
            // An agent of ana's is there too, with a document of its own.
            peer("nixie", "ana.1", figures(9).document()),
            peer("nixie", "nixie.host", json!({"name": "host"})),
        ],
    );
    let told = (HqSharing::Shares, Some(figures(7)));
    let status = status_until(&hq, "ana.2's figures", |s| shares(s, "ana.2") == told).await;
    assert_eq!(shares(&status, "ana.3"), (HqSharing::Shares, None));
    assert_eq!(shares(&status, "ana.1"), nothing, "this device tells none");

    // The next minute's document replaces the last one.
    alpha.set_peers(KEY, vec![peer("ana", "ana.2", figures(8).document())]);
    let next = (HqSharing::Shares, Some(figures(8)));
    let status = status_until(&hq, "the next figures", |s| shares(s, "ana.2") == next).await;
    assert_eq!(shares(&status, "ana.3"), (HqSharing::Away, None));

    // This device's own connection drops: nothing is known of the others.
    alpha.set(LinkState::Offline);
    alpha.set_presence_known(false);
    status_until(&hq, "not heard", |s| {
        shares(s, "ana.2") == (HqSharing::Unknown, None)
    })
    .await;
    // Back again, and ana.2 is not there.
    alpha.set_peers(KEY, Vec::new());
    alpha.set(LinkState::Connected);
    alpha.set_presence_known(true);
    status_until(&hq, "away", |s| {
        shares(s, "ana.2") == (HqSharing::Away, None)
    })
    .await;
}

/// INV-1: a drive that is a group's, or another person's too, is no place for
/// figures: none is heard there, and none is told, whoever asks.
#[tokio::test(start_paused = true)]
async fn only_a_drive_of_the_persons_alone_has_figures() {
    for (kind, people, own) in [
        (Personal, &["ana"][..], true),
        (Personal, &["ana", "ben"][..], false),
        (Personal, &["ben"][..], false),
        (Group, &["ana"][..], false),
    ] {
        let (hq, alpha, _world) = linked_to("alpha", kind, people).await;
        alpha.set_peers(KEY, vec![peer("ana", "ana.2", figures(7).document())]);
        tokio::time::sleep(Duration::from_secs(5)).await;
        let drive = OwnDrive {
            domain: "alpha".to_owned(),
            heard: true,
        };
        let expected: Vec<OwnDrive> = own.then_some(drive).into_iter().collect();
        assert_eq!(*hq.own_drives().borrow(), expected, "{kind:?} {people:?}");
        let heard = shares(&hq.status().borrow(), "ana.2").1.is_some();
        assert_eq!(heard, own, "{kind:?} {people:?}");

        let told = hq.tell_figures("alpha", Some(&figures(1)));
        assert_eq!(told.is_ok(), own, "{kind:?} {people:?}");
        let mine = shares(&hq.status().borrow(), "ana.1").0;
        let shared = if own {
            HqSharing::Shares
        } else {
            HqSharing::Nothing
        };
        assert_eq!(mine, shared, "{kind:?} {people:?}");
        hq.tell_figures("alpha", None).expect("a leave");
        let left = shares(&hq.status().borrow(), "ana.1").0;
        assert_eq!(left, HqSharing::Nothing);
        assert_eq!(
            hq.tell_figures("beta", Some(&figures(1))),
            Err(ReplicaError::NotSyncing)
        );
    }
}

/// What this device told goes with the connection it told it over.
#[tokio::test(start_paused = true)]
async fn this_device_shares_only_while_its_document_stands() {
    let (hq, alpha, _world) = linked_to("alpha", Personal, &["ana"]).await;
    hq.tell_figures("alpha", Some(&figures(1))).expect("told");
    assert_eq!(shares(&hq.status().borrow(), "ana.1").0, HqSharing::Shares);
    alpha.set(LinkState::Offline);
    alpha.set_presence_known(false);
    status_until(&hq, "gone", |s| shares(s, "ana.1").0 == HqSharing::Nothing).await;
    let told = hq.tell_figures("alpha", Some(&figures(2)));
    assert_eq!(told, Err(ReplicaError::NotSyncing), "nobody hears it");
    // A leave goes all the same: on a new connection a document may stand
    // before it is known who is there.
    alpha.set(LinkState::Connected);
    hq.tell_figures("alpha", None).expect("a leave");
}

/// Somebody who joined is seen in the directory as it is, before the status
/// was made anew with them.
#[tokio::test(start_paused = true)]
async fn figures_are_not_told_where_somebody_just_joined() {
    let (hq, alpha, _world) = linked_to("alpha", Personal, &["ana"]).await;
    *lock(&alpha.rows) = rows("alpha", &["ana", "ben"]);
    assert!(hq.own_drives().borrow().iter().any(|drive| drive.heard));
    let told = hq.tell_figures("alpha", Some(&figures(1)));
    assert_eq!(told, Err(ReplicaError::NotSyncing));
}

#[test]
fn a_document_that_does_not_read_is_no_figures() {
    let good = figures(7).document();
    assert_eq!(DeviceFiguresVm::read(&good), Some(figures(7)));
    // What a device could not read is not there, or null.
    let bare = json!({"v": 1, "atMs": 7, "cpuPercent": null, "later": "a field"});
    assert!(DeviceFiguresVm::read(&bare).is_some_and(|f| f.memory_used_bytes.is_none()));
    let with = |key: &str, value: Value| {
        let mut document = good.clone();
        document[key] = value;
        document
    };
    for bad in [
        json!(null),
        json!([]),
        json!({"name": "host"}),
        with("v", json!(2)),
        with("v", json!("1")),
        with("atMs", json!(null)),
        with("cpuPercent", json!(101)),
        with("keeperCpuPercent", json!(-1)),
        with("memoryUsedBytes", json!(-1)),
    ] {
        assert_eq!(DeviceFiguresVm::read(&bad), None, "{bad}");
    }
}
