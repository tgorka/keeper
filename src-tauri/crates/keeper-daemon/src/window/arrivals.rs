//! What arrives in a person's own drives and which of their devices transcribes it
//! (D-73): the one read of it, and the one word that changes it, over whichever `Hq`
//! holds the domains — keeperd's in daemon mode (`arrivals_read`, `arrivals_say`), the
//! window's own otherwise.
//!
//! Only the drives of the person's personal domain: which device it is, is said in
//! records only that person's devices read, so two people could not agree on one Mac
//! for a drive they share.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use keeper_accounts_api::DomainKind;
use keeper_files::recordings::{Arrival, Holding};
use keeper_files::Files;
use keeper_hq_client::Hq;
use keeper_ports::{Source, Unit};
use keeper_settings::transcriber::{self, Word};
use keeper_settings::{device, Settings};
use serde::{Deserialize, Serialize};

use crate::arrivals_here::{ArrivalsHere, Place};

/// The person's records have not reached this device, or it has none among them.
pub(crate) const NOT_KNOWN: &str =
    "keeper does not know yet which of your devices transcribes here. \
     It will once this device has synced with your account.";

const NO_SUCH_DRIVE: &str = "This drive is not one of your own on this device.";

/// What is asked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArrivalsAsk {
    /// This device's id in `settings_devices`.
    pub device: String,
    /// The recordings too, of the drives this device is named for and of those of
    /// `folders`.
    pub recordings: bool,
    /// Folders to say the holdings of: the drive's id and the drive-relative folder.
    pub folders: Vec<(String, String)>,
}

/// One of the person's own drives with a folder on this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArrivalsDrive {
    /// The id keeper keys it by: `files-<hex>`.
    pub id: String,
    pub name: String,
    /// Its folder on this device.
    pub folder: PathBuf,
    /// What each of the person's devices said of it.
    pub words: Vec<Word>,
    /// The name of the device that transcribes for it, where one does.
    pub named: Option<String>,
    /// This device transcribes what arrives there: the records name it, and the drive is
    /// on its own list ([`crate::arrivals_here`]).
    pub here: bool,
    /// `None` where they were not asked for, or are not all known yet.
    pub arrivals: Option<Vec<Arrival>>,
    /// The holdings of each folder asked for; one that could not be read is left out.
    pub holdings: BTreeMap<String, Vec<Holding>>,
}

/// The person's personal domain and their records in it, as `device` reads them.
///
/// Only subscribes `settings_owner` when `allow_subscribe` is `true` so
/// unopted devices never pull `settings_owner` opportunistically.
fn records(hq: &Hq, device: &str, allow_subscribe: bool) -> Result<(String, Settings), String> {
    let domain = own_domain(hq)?;
    let source: Source = hq.domain_link(&domain).ok_or(NOT_KNOWN)?.source;
    if allow_subscribe {
        // The replica keeps the unit; asking again changes nothing.
        source
            .replica
            .subscribe(Unit::of("settings_owner", &source.actor))
            .map_err(|error| error.to_string())?;
    }
    let settings = Settings::linked(source, device.to_owned());
    if !transcriber::known(&settings).map_err(|error| error.to_string())? {
        return Err(NOT_KNOWN.to_owned());
    }
    Ok((domain, settings))
}

/// The name of each of the person's devices, by its id; `device` has to be one.
fn names(settings: &Settings, device: &str) -> Result<HashMap<String, String>, String> {
    let (Some(source), Some(me)) = (settings.source(), settings.me()) else {
        return Err(NOT_KNOWN.to_owned());
    };
    let rows = device::devices(&*source.replica, &me.actor).map_err(|error| error.to_string())?;
    let bound = rows
        .iter()
        .any(|row| row.device_id == device && row.client_id == me.client);
    if !bound {
        return Err(NOT_KNOWN.to_owned());
    }
    Ok(rows
        .into_iter()
        .map(|row| (row.device_id, row.name))
        .collect())
}

/// The person's own drives with a folder here, `open` answering a domain's files as
/// this device holds them. Nothing is fetched.
///
/// # Errors
///
/// A sentence: the person's records are not known here, or the domain does not open.
pub fn read(
    hq: &Hq,
    open: impl Fn(&str) -> Result<Files, String>,
    ask: &ArrivalsAsk,
    list: &ArrivalsHere,
) -> Result<Vec<ArrivalsDrive>, String> {
    read_with_subscribe(hq, open, ask, list, true)
}

/// [`read`] with explicit control over whether `settings_owner` may be
/// subscribed (`false` on unopted daemon/preview-gated devices).
///
/// # Errors
///
/// As [`read`].
pub fn read_with_subscribe(
    hq: &Hq,
    open: impl Fn(&str) -> Result<Files, String>,
    ask: &ArrivalsAsk,
    list: &ArrivalsHere,
    allow_subscribe: bool,
) -> Result<Vec<ArrivalsDrive>, String> {
    let (domain, settings) = records(hq, &ask.device, allow_subscribe)?;
    read_in(&open(&domain)?, &settings, ask, list)
}

/// [`read`] of one domain, whose files and records are at hand.
fn read_in(
    files: &Files,
    settings: &Settings,
    ask: &ArrivalsAsk,
    list: &ArrivalsHere,
) -> Result<Vec<ArrivalsDrive>, String> {
    let names = names(settings, &ask.device)?;
    let mut words = transcriber::words(settings).map_err(|error| error.to_string())?;
    let held = files.held_drives().map_err(|error| error.to_string())?;
    let mut drives = Vec::with_capacity(held.len());
    for row in held {
        let id = row.reference.drive_id();
        let words = words.remove(&row.reference.to_string()).unwrap_or_default();
        let named = transcriber::named(&words);
        let wrote_there = ask.folders.iter().any(|(drive, _)| *drive == id);
        let here = named == Some(ask.device.as_str()) && list.has(&id);
        let arrivals = if ask.recordings && (here || wrote_there) {
            files.arrivals(&row.drive).unwrap_or_else(|error| {
                tracing::info!(target: "keeper::daemon", drive = %row.drive, %error, "files: what arrived in a drive is not read");
                None
            })
        } else {
            None
        };
        let holdings = ask
            .folders
            .iter()
            .filter(|(drive, _)| *drive == id)
            .filter_map(|(_, folder)| {
                // A drive whose rows are on their way holds more than they say.
                let holds = files.known_holdings(&row.drive, folder).ok()??;
                Some((folder.clone(), holds))
            })
            .collect();
        drives.push(ArrivalsDrive {
            named: named.map(|device| {
                // A device whose record is gone still said it.
                let name = names.get(device).filter(|name| !name.is_empty());
                name.cloned().unwrap_or_else(|| "another device".to_owned())
            }),
            here,
            id,
            name: row.drive,
            folder: row.folder,
            words,
            arrivals,
            holdings,
        });
    }
    Ok(drives)
}

/// One of the person's own drives on a device that has no record among theirs, for the
/// switch in Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnboundDrive {
    pub id: String,
    pub name: String,
    pub folder: PathBuf,
    /// How it stands on this device's list.
    pub place: Option<Place>,
    /// While the drives wait: what arrived there; `None` where that is not known.
    pub arrivals: Option<Vec<Arrival>>,
}

/// The domain the person's own drives are in, with a folder here for some.
fn own_domain(hq: &Hq) -> Result<String, String> {
    hq.domains()
        .borrow()
        .domains
        .iter()
        .find(|entry| entry.kind == DomainKind::Personal && entry.files_writes.is_some())
        .map(|entry| entry.name.clone())
        .ok_or_else(|| NOT_KNOWN.to_owned())
}

/// The person's own drives with a folder here, read without their records: those turned
/// on in `list` alone where they `wait`, with what waits in each.
///
/// # Errors
///
/// A sentence: the person's domain is not known here, or does not open.
pub fn unbound(
    hq: &Hq,
    open: impl Fn(&str) -> Result<Files, String>,
    list: &ArrivalsHere,
    wait: bool,
) -> Result<Vec<UnboundDrive>, String> {
    unbound_in(&open(&own_domain(hq)?)?, list, wait)
}

fn unbound_in(files: &Files, list: &ArrivalsHere, wait: bool) -> Result<Vec<UnboundDrive>, String> {
    let held = files.held_drives().map_err(|error| error.to_string())?;
    let mut drives = Vec::with_capacity(held.len());
    for row in held {
        let place = list.drives.get(&row.reference.to_string()).cloned();
        let turned_on = matches!(place, Some(Place::On | Place::Asked { .. }));
        if wait && !turned_on {
            continue;
        }
        let arrivals = wait
            .then(|| files.arrivals(&row.drive))
            .transpose()
            .unwrap_or_else(|error| {
                tracing::info!(target: "keeper::daemon", drive = %row.drive, %error, "files: what arrived in a drive is not read");
                None
            })
            .flatten();
        drives.push(UnboundDrive {
            id: row.reference.drive_id(),
            name: row.drive,
            folder: row.folder,
            place,
            arrivals,
        });
    }
    Ok(drives)
}

/// The `files:` reference of the drive whose id is `drive` among the person's own.
///
/// # Errors
///
/// A sentence: as [`unbound`], or the drive is not one of theirs.
pub fn reference_of(
    hq: &Hq,
    open: impl Fn(&str) -> Result<Files, String>,
    drive: &str,
) -> Result<String, String> {
    reference_in(&open(&own_domain(hq)?)?, drive)
}

fn reference_in(files: &Files, drive: &str) -> Result<String, String> {
    let held = files.held_drives().map_err(|error| error.to_string())?;
    held.into_iter()
        .map(|row| row.reference)
        .find(|reference| reference.drive_id() == drive)
        .map(|reference| reference.to_string())
        .ok_or_else(|| NO_SUCH_DRIVE.to_owned())
}

/// `device` transcribes what arrives in the drive whose id is `drive`, or no longer
/// does.
///
/// # Errors
///
/// A sentence: the records are not known here, the drive is not one of the person's
/// own, or the word was refused.
pub fn say(
    hq: &Hq,
    open: impl Fn(&str) -> Result<Files, String>,
    device: &str,
    drive: &str,
    transcribes: bool,
    now_ms: i64,
) -> Result<String, String> {
    say_with_subscribe(hq, open, device, drive, transcribes, now_ms, true)
}

/// [`say`] with explicit control over whether `settings_owner` may be
/// subscribed (`false` on unopted daemon/preview-gated devices).
///
/// # Errors
///
/// As [`say`].
pub fn say_with_subscribe(
    hq: &Hq,
    open: impl Fn(&str) -> Result<Files, String>,
    device: &str,
    drive: &str,
    transcribes: bool,
    now_ms: i64,
    allow_subscribe: bool,
) -> Result<String, String> {
    let (domain, settings) = records(hq, device, allow_subscribe)?;
    say_in(
        &open(&domain)?,
        &settings,
        device,
        drive,
        transcribes,
        now_ms,
    )
}

fn say_in(
    files: &Files,
    settings: &Settings,
    device: &str,
    drive: &str,
    transcribes: bool,
    now_ms: i64,
) -> Result<String, String> {
    names(settings, device)?;
    let reference = reference_in(files, drive)?;
    transcriber::say(settings, &reference, transcribes, now_ms)
        .map_err(|error| error.to_string())?;
    Ok(reference)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use keeper_accounts_api::Role;
    use keeper_files::Layout;
    use keeper_ports::Replica as _;
    use keeper_settings::device::ThisDevice;
    use keeper_settings::moved;
    use keeper_testkit::files::{FilesReplica, FilesServer};
    use keeper_testkit::hub::Hub;

    use super::*;

    const DESK: &str = "01JDESK0000000000000000000";
    const LAP: &str = "01JLAP00000000000000000000";

    /// One Mac of the person: its records and its files of the domain `ana`.
    struct Mac {
        device: String,
        settings: Settings,
        files: Files,
        list: std::cell::RefCell<ArrivalsHere>,
        _dirs: [tempfile::TempDir; 2],
    }

    fn mac(hub: &Hub, server: &Arc<FilesServer>, name: &str, id: &str) -> Mac {
        let client = format!("{name}.1");
        let (source, records) = hub.source("ana", "ana", &client);
        let this = ThisDevice {
            device_id: id.to_owned(),
            name: name.to_owned(),
            class: "desktop".to_owned(),
            platform: "macos".to_owned(),
            version: "0.14.0".to_owned(),
            machine: None,
        };
        assert!(moved::link(source.clone(), &this, 1)
            .expect("link")
            .is_none());
        records.sync_now();
        let (settings, bound) = moved::link(source, &this, 1)
            .expect("bind")
            .expect("granted");
        records.sync_now();

        let dirs = [(); 2].map(|()| tempfile::tempdir().expect("a folder"));
        let replica = FilesReplica::new(Arc::clone(server), "ana", &client, Role::Owner);
        for unit in keeper_files::units("ana", "ana", &client) {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();
        let files = Files::new(
            "https://hq.example",
            replica.source("ana"),
            None,
            &Layout::under(dirs[0].path()),
        )
        .expect("files");
        files.subscribe_drives().expect("drives");
        replica.pull();
        files.set_folder("ana", dirs[1].path()).expect("folder");
        Mac {
            device: bound.device_id,
            settings,
            files,
            list: std::cell::RefCell::default(),
            _dirs: dirs,
        }
    }

    impl Mac {
        fn read(&self, recordings: bool, folders: &[(&str, &str)]) -> ArrivalsDrive {
            self.settings.source().expect("a source").replica.sync_now();
            let ask = ArrivalsAsk {
                device: self.device.clone(),
                recordings,
                folders: folders
                    .iter()
                    .map(|(drive, folder)| ((*drive).to_owned(), (*folder).to_owned()))
                    .collect(),
            };
            let mut drives =
                read_in(&self.files, &self.settings, &ask, &self.list.borrow()).expect("read");
            assert_eq!(drives.len(), 1);
            drives.remove(0)
        }

        fn says(&self, drive: &str, on: bool, now_ms: i64) -> Result<(), String> {
            let reference = say_in(&self.files, &self.settings, &self.device, drive, on, now_ms)?;
            self.list.replace_with(|list| {
                std::mem::take(list).after("ana", "ana", &reference, on.then_some(Place::On))
            });
            Ok(())
        }
    }

    fn domain() -> Arc<FilesServer> {
        let server = FilesServer::new("ana");
        let root = server.create_drive("owner", "ana");
        let folder = ["media", "recordings", "one"]
            .iter()
            .fold(root, |parent, name| server.mkdir("owner", &parent, name));
        let content = format!("sha256:{}", "a".repeat(64));
        server.create_file("owner", &folder, "transcript.json", &content, 10);
        server
    }

    /// E13-REQ-04: each Mac is shown who has the drive, and only that one is told what
    /// arrived in it.
    #[test]
    fn only_the_named_mac_is_told_what_arrived() {
        let (hub, server) = (Hub::checking_settings(), domain());
        let (desk, lap) = (
            mac(&hub, &server, "desk", DESK),
            mac(&hub, &server, "lap", LAP),
        );
        let drive = desk.read(true, &[]);
        assert_eq!((drive.named, drive.arrivals), (None, None));

        desk.says(&drive.id, true, 100).expect("said");
        let (at_desk, at_lap) = (desk.read(true, &[]), lap.read(true, &[]));
        assert_eq!(at_desk.named.as_deref(), Some("desk"));
        assert_eq!(at_lap.named.as_deref(), Some("desk"));
        assert_eq!(at_desk.arrivals, Some(Vec::new()));
        assert_eq!(at_lap.arrivals, None);
        assert_eq!(desk.read(false, &[]).arrivals, None);
        // One that once wrote there still hears where its recordings are.
        let wrote = [(drive.id.as_str(), "media/recordings/one")];
        assert_eq!(lap.read(true, &wrote).arrivals, Some(Vec::new()));

        lap.says(&drive.id, true, 200).expect("said");
        assert_eq!(desk.read(true, &[]).arrivals, None);
        assert_eq!(lap.read(true, &[]).arrivals, Some(Vec::new()));
        assert_eq!(
            lap.says("files-of-somebody-else", true, 300),
            Err(NO_SUCH_DRIVE.to_owned())
        );
    }

    /// A record that names this Mac starts nothing here by itself: a Mac set up anew
    /// takes over its old one. The person's own word on this Mac does.
    #[test]
    fn a_record_taken_over_starts_nothing_until_the_person_says_so_here() {
        let (hub, server) = (Hub::checking_settings(), domain());
        let desk = mac(&hub, &server, "desk", DESK);
        let id = desk.read(true, &[]).id;
        desk.says(&id, true, 100).expect("said");
        assert!(desk.read(true, &[]).here);

        desk.list.take();
        let anew = desk.read(true, &[]);
        assert_eq!(anew.named.as_deref(), Some("desk"), "the record stands");
        assert_eq!((anew.here, anew.arrivals), (false, None));

        desk.says(&id, true, 200).expect("said");
        let on = desk.read(true, &[]);
        assert_eq!((on.here, on.arrivals), (true, Some(Vec::new())));
        desk.says(&id, false, 300).expect("said");
        assert!(!desk.read(true, &[]).here);
    }

    /// A folder is asked for in its own drive alone, and one that is gone holds nothing.
    #[test]
    fn a_folders_holdings_are_answered_for_its_own_drive() {
        let (hub, server) = (Hub::checking_settings(), domain());
        let desk = mac(&hub, &server, "desk", DESK);
        let id = desk.read(false, &[]).id;
        let holdings = desk
            .read(
                false,
                &[
                    (&id, "media/recordings/one"),
                    (&id, "media/recordings/gone"),
                    ("files-other", "media"),
                ],
            )
            .holdings;
        let names: Vec<(&str, Vec<&str>)> = holdings
            .iter()
            .map(|(folder, holds)| {
                (
                    folder.as_str(),
                    holds.iter().map(|one| one.name.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            names,
            [
                ("media/recordings/gone", vec![]),
                ("media/recordings/one", vec!["transcript.json"]),
            ]
        );
        assert!(Path::new(&desk.read(false, &[]).folder).is_absolute());
    }

    /// A device that is not in the person's records says nothing and is told nothing.
    #[test]
    fn a_device_without_its_record_is_refused() {
        let (hub, server) = (Hub::checking_settings(), domain());
        let mut desk = mac(&hub, &server, "desk", DESK);
        desk.device = LAP.to_owned();
        let ask = ArrivalsAsk {
            device: desk.device.clone(),
            ..ArrivalsAsk::default()
        };
        assert_eq!(
            read_in(&desk.files, &desk.settings, &ask, &ArrivalsHere::default()),
            Err(NOT_KNOWN.to_owned())
        );
        assert_eq!(desk.says("files-x", true, 1), Err(NOT_KNOWN.to_owned()));
    }
}
