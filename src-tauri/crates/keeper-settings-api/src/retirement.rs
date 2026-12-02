//! The retirement of git sync (story 121.4): one person-level retirement
//! record and one acknowledgement per device, both `settings_values` records
//! of 121.1's shape (no new table).
//!
//! - `*/drives.retired` ([`RETIRED_KEY`]) is written by the first of the
//!   person's devices to run the release without `keeper-sync`. It lists every
//!   git drive the person still had an offer for (name, remote host, the
//!   devices that used it), the device records the person had when it was
//!   written, and the decision that ended git sync. The same commit deletes
//!   those `*/offer:drive:<reference>` records, so the offers stop at once
//!   everywhere, older keepers included.
//! - A later device adds only what it alone knows (its own git drives, and
//!   itself) and never removes an entry.
//! - `<device>/drives.retired.ack` ([`ACK_KEY`]) is written only by its device
//!   (121.1's one-writer rule for device-keyed records). The device whose
//!   acknowledgement completes the record (every device it lists has
//!   acknowledged) deletes the record.
//!
//! Pure rules only: the caller reads the records, applies the plan in one
//! commit, and shows the notice. `syncular/settings.vectors.json`'s
//! `retirements` section pins every rule here.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::record::{record_id, Device};

/// Key of the person-level retirement record (`*/drives.retired`).
pub const RETIRED_KEY: &str = "drives.retired";

/// Key of a device's acknowledgement (`<device>/drives.retired.ack`).
pub const ACK_KEY: &str = "drives.retired.ack";

/// One git drive keeper no longer syncs or offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetiredDrive {
    /// The drive's name as the person knows it.
    pub name: String,
    /// The repository's remote host (never a domain).
    pub remote_host: String,
    /// Device ids that synced this drive.
    pub devices: BTreeSet<String>,
}

/// The value of `*/drives.retired`, stored as JSON.
///
/// `drives` is kept sorted by `(name, remote_host)` and unique on that pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetirementRecord {
    /// The decision that ended git sync (`D-<n>` in keeper's `docs/decisions.md`).
    pub decision: String,
    /// Every retired git drive.
    pub drives: Vec<RetiredDrive>,
    /// The person's device ids the record waits on.
    pub devices: BTreeSet<String>,
}

/// The value of `<device>/drives.retired.ack`, stored as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acknowledgement {
    /// The decision acknowledged, copied from the record.
    pub decision: String,
}

/// A drive offer the person still holds (`*/offer:drive:<reference>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriveOffer {
    /// The offer's reference (the key after `offer:drive:`).
    pub reference: String,
    /// The drive's name.
    pub name: String,
    /// The repository's remote host.
    pub remote_host: String,
    /// Device ids the offer says use the drive.
    pub devices: BTreeSet<String>,
}

/// A git drive in this device's own records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnDrive {
    /// The drive's name.
    pub name: String,
    /// The repository's remote host.
    pub remote_host: String,
}

/// What a device does on its first launch of the release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleasePlan {
    /// The record to upsert at `*/drives.retired`, or `None` when the stored
    /// record already says everything (no write).
    pub record: Option<RetirementRecord>,
    /// Ids (`*/offer:drive:<reference>`) of the offer records deleted in the
    /// same commit, in the order of `offers`.
    pub delete_offers: Vec<String>,
}

/// One line of the notice in Settings › Sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoticeEntry {
    /// The drive's name.
    pub name: String,
    /// The repository's remote host.
    pub remote_host: String,
    /// `true` when this device synced it, `false` when it was only offered here.
    pub here: bool,
}

/// What dismissing the notice does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AckPlan {
    /// The id this device writes its [`Acknowledgement`] at
    /// (`<device>/drives.retired.ack`).
    pub ack_id: String,
    /// Whether this acknowledgement completes the record, so the same commit
    /// deletes `*/drives.retired`.
    pub delete_record: bool,
}

/// The record id of the retirement record (`*/drives.retired`).
#[must_use]
pub fn retired_id() -> String {
    record_id(&Device::Person, RETIRED_KEY)
}

/// The record id of `device`'s acknowledgement (`<device>/drives.retired.ack`).
#[must_use]
pub fn ack_id(device: &str) -> String {
    record_id(&Device::Device(device.to_owned()), ACK_KEY)
}

/// The plan for `device`'s first launch of the release.
///
/// - `existing` `None` (first device): the record holds every offer in
///   `offers` and every drive of `own` (each with `device` among its devices),
///   merged on `(name, remote_host)` with device sets unioned; its `devices`
///   are `device_records` plus `device`; `decision` is `decision`.
/// - `existing` `Some`: the stored record plus `own` (with `device`), plus any
///   offer still in `offers`, plus `device` in `devices`; `decision` stays the
///   stored one; nothing is ever removed. `record` is `None` when the result
///   equals the stored record.
///
/// Every offer in `offers` is deleted (`delete_offers`), whichever case.
#[must_use]
pub fn on_release(
    existing: Option<&RetirementRecord>,
    decision: &str,
    device: &str,
    device_records: &BTreeSet<String>,
    offers: &[DriveOffer],
    own: &[OwnDrive],
) -> ReleasePlan {
    let delete_offers = offers
        .iter()
        .map(|offer| format!("*/offer:drive:{}", offer.reference))
        .collect();

    let record = match existing {
        None => {
            let mut drives = Vec::with_capacity(offers.len() + own.len());
            for offer in offers {
                merge_drive(
                    &mut drives,
                    &offer.name,
                    &offer.remote_host,
                    offer.devices.iter().map(String::as_str),
                );
            }
            for drive in own {
                merge_drive(
                    &mut drives,
                    &drive.name,
                    &drive.remote_host,
                    std::iter::once(device),
                );
            }
            sort_drives(&mut drives);

            let mut devices = device_records.clone();
            if !devices.contains(device) {
                devices.insert(device.to_owned());
            }

            Some(RetirementRecord {
                decision: decision.to_owned(),
                drives,
                devices,
            })
        }
        Some(stored) => {
            let mut next = stored.clone();
            for offer in offers {
                merge_drive(
                    &mut next.drives,
                    &offer.name,
                    &offer.remote_host,
                    offer.devices.iter().map(String::as_str),
                );
            }
            for drive in own {
                merge_drive(
                    &mut next.drives,
                    &drive.name,
                    &drive.remote_host,
                    std::iter::once(device),
                );
            }
            sort_drives(&mut next.drives);
            if !next.devices.contains(device) {
                next.devices.insert(device.to_owned());
            }

            (next != *stored).then_some(next)
        }
    };

    ReleasePlan {
        record,
        delete_offers,
    }
}

/// The notice `device` shows: every drive of `record` and of `own`, merged on
/// `(name, remote_host)` and sorted by it; `here` is `true` when `device` is
/// among the drive's devices in `record` or the drive is in `own`.
#[must_use]
pub fn notice(record: &RetirementRecord, device: &str, own: &[OwnDrive]) -> Vec<NoticeEntry> {
    let mut entries: BTreeMap<(&str, &str), bool> = BTreeMap::new();
    for drive in &record.drives {
        let here = drive.devices.contains(device);
        entries
            .entry((drive.name.as_str(), drive.remote_host.as_str()))
            .and_modify(|flag| *flag |= here)
            .or_insert(here);
    }
    for drive in own {
        entries.insert((drive.name.as_str(), drive.remote_host.as_str()), true);
    }
    entries
        .into_iter()
        .map(|((name, remote_host), here)| NoticeEntry {
            name: name.to_owned(),
            remote_host: remote_host.to_owned(),
            here,
        })
        .collect()
}

/// The plan when `device` dismisses the notice. `acknowledged` holds the
/// devices whose acknowledgement is already stored. The record is complete
/// when every device of its `devices` (the person's device records) is in
/// `acknowledged` or is `device`; a drive's `devices` do not hold it open.
#[must_use]
pub fn on_acknowledge(
    record: &RetirementRecord,
    device: &str,
    acknowledged: &BTreeSet<String>,
) -> AckPlan {
    let delete_record = record
        .devices
        .iter()
        .all(|id| id == device || acknowledged.contains(id));
    AckPlan {
        ack_id: ack_id(device),
        delete_record,
    }
}

fn merge_drive<'a>(
    drives: &mut Vec<RetiredDrive>,
    name: &str,
    remote_host: &str,
    devices: impl IntoIterator<Item = &'a str>,
) {
    if let Some(existing) = drives
        .iter_mut()
        .find(|d| d.name == name && d.remote_host == remote_host)
    {
        for device in devices {
            if !existing.devices.contains(device) {
                existing.devices.insert(device.to_owned());
            }
        }
    } else {
        drives.push(RetiredDrive {
            name: name.to_owned(),
            remote_host: remote_host.to_owned(),
            devices: devices.into_iter().map(str::to_owned).collect(),
        });
    }
}

fn sort_drives(drives: &mut [RetiredDrive]) {
    drives.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.remote_host.cmp(&b.remote_host))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|&s| s.to_owned()).collect()
    }

    fn sample_first_plan() -> ReleasePlan {
        let offers = vec![
            DriveOffer {
                reference: "ref-r".to_owned(),
                name: "R".to_owned(),
                remote_host: "git.example.com".to_owned(),
                devices: set(&["H"]),
            },
            DriveOffer {
                reference: "ref-s".to_owned(),
                name: "S".to_owned(),
                remote_host: "git.example.com".to_owned(),
                devices: set(&["M"]),
            },
        ];
        let own = vec![OwnDrive {
            name: "R".to_owned(),
            remote_host: "git.example.com".to_owned(),
        }];
        on_release(None, "D-42", "H", &set(&["H", "M"]), &offers, &own)
    }

    #[test]
    fn first_device_builds_record_and_deletes_offers() {
        let plan = sample_first_plan();
        assert_eq!(
            plan.delete_offers,
            vec!["*/offer:drive:ref-r", "*/offer:drive:ref-s"]
        );
        assert_eq!(
            plan.record,
            Some(RetirementRecord {
                decision: "D-42".to_owned(),
                drives: vec![
                    RetiredDrive {
                        name: "R".to_owned(),
                        remote_host: "git.example.com".to_owned(),
                        devices: set(&["H"]),
                    },
                    RetiredDrive {
                        name: "S".to_owned(),
                        remote_host: "git.example.com".to_owned(),
                        devices: set(&["M"]),
                    },
                ],
                devices: set(&["H", "M"]),
            })
        );
    }

    #[test]
    fn later_device_with_nothing_new_returns_none() {
        let existing = sample_first_plan()
            .record
            .expect("first device should produce a record");
        let own = vec![OwnDrive {
            name: "S".to_owned(),
            remote_host: "git.example.com".to_owned(),
        }];
        let plan = on_release(Some(&existing), "D-99", "M", &BTreeSet::new(), &[], &own);
        assert!(plan.record.is_none());
        assert!(plan.delete_offers.is_empty());
    }

    #[test]
    fn later_device_adds_own_drive_and_itself_without_removing() {
        let existing = sample_first_plan()
            .record
            .expect("first device should produce a record");
        let own = vec![OwnDrive {
            name: "T".to_owned(),
            remote_host: "code.example.org".to_owned(),
        }];
        let plan = on_release(Some(&existing), "D-99", "N", &BTreeSet::new(), &[], &own);
        assert!(plan.delete_offers.is_empty());
        let updated = plan
            .record
            .expect("later device with new drive and id should update record");
        assert_eq!(updated.decision, "D-42");
        assert_eq!(updated.devices, set(&["H", "M", "N"]));
        assert_eq!(
            updated.drives,
            vec![
                RetiredDrive {
                    name: "R".to_owned(),
                    remote_host: "git.example.com".to_owned(),
                    devices: set(&["H"]),
                },
                RetiredDrive {
                    name: "S".to_owned(),
                    remote_host: "git.example.com".to_owned(),
                    devices: set(&["M"]),
                },
                RetiredDrive {
                    name: "T".to_owned(),
                    remote_host: "code.example.org".to_owned(),
                    devices: set(&["N"]),
                },
            ]
        );
    }

    #[test]
    fn notice_marks_drives_present_on_device() {
        let record = sample_first_plan()
            .record
            .expect("first device should produce a record");
        let own = vec![OwnDrive {
            name: "S".to_owned(),
            remote_host: "git.example.com".to_owned(),
        }];
        assert_eq!(
            notice(&record, "M", &own),
            vec![
                NoticeEntry {
                    name: "R".to_owned(),
                    remote_host: "git.example.com".to_owned(),
                    here: false,
                },
                NoticeEntry {
                    name: "S".to_owned(),
                    remote_host: "git.example.com".to_owned(),
                    here: true,
                },
            ]
        );
    }

    #[test]
    fn acknowledge_deletes_record_only_when_all_devices_acknowledged() {
        let record = sample_first_plan()
            .record
            .expect("first device should produce a record");

        let ack_h = on_acknowledge(&record, "H", &BTreeSet::new());
        assert_eq!(ack_h.ack_id, "H/drives.retired.ack");
        assert!(!ack_h.delete_record);

        let ack_m = on_acknowledge(&record, "M", &set(&["H"]));
        assert_eq!(ack_m.ack_id, "M/drives.retired.ack");
        assert!(ack_m.delete_record);
    }
}
