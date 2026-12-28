//! Which drives this device transcribes what arrives in (D-73), as the device itself
//! keeps it, in `wire/state.db`.
//!
//! The person's records say which of their devices has a drive
//! ([`keeper_settings::transcriber`]). That alone starts nothing here: a device set up
//! anew takes over its old record, and whoever agreed to a preview of their settings
//! has not agreed to that. A drive is on this list for one of two reasons: what arrived
//! in it was transcribed here before there was a list ([`settle`] looks once), or the
//! person turned it on with the switch. Neither agreeing to the preview nor taking that
//! back changes the list, nor does signing out: it is one person's, and waits for them.
//! Forgetting the account or its server empties it.
//!
//! The switch needs the account and nothing more. Where the person's records are not on
//! this device it is the switch that asks for them ([`Place::Asked`]), and [`fulfil`]
//! writes this device's record once they are here. They are read for this alone: no
//! setting among them is applied or shown.
//!
//! A drive on the list is transcribed here only while the records name this device too,
//! so turning another device on still takes the role from this one.

use std::collections::BTreeMap;

use keeper_files_api::roles::FilesRef;
use keeper_ports::Source;
use keeper_settings::device::ThisDevice;
use keeper_settings::records::VALUES;
use keeper_settings::transcriber;
use keeper_settings::{device, moved, Settings};
use serde::{Deserialize, Serialize};

use crate::state::{StateError, StateStore};

/// Its key in `wire/state.db`.
pub const ARRIVALS_HERE: &str = "transcription.arrivals_here";

/// How a drive stands on the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// What arrives there is transcribed here, while the records name this device.
    On,
    /// The person turned it on, and the records are not here yet to say so in. `over`:
    /// they were told before that another device has the drive.
    Asked { over: bool },
    /// Another device had it when the person turned it on here. Nothing is taken from
    /// that one until they turn it on again, knowing.
    Elsewhere { name: String },
}

/// The list, and whose it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArrivalsHere {
    /// The person, as [`crate::state::preview_subject_hash`] names them, or the actor a
    /// device paired by a code is paired as. `None` while the list was carried over and
    /// the server has not said yet whose pairing this is: nothing is transcribed by it
    /// until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Who they are in their personal domain.
    #[serde(default)]
    pub actor: String,
    /// This device's id in `settings_devices` when a drive was last put on the list.
    #[serde(default)]
    pub device: String,
    /// Tells this machine from another when its record is written ([`ThisDevice::machine`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// The drives, by their `files:` references.
    #[serde(default)]
    pub drives: BTreeMap<String, Place>,
}

impl ArrivalsHere {
    /// Whether the list is `subject`'s.
    #[must_use]
    pub fn is_of(&self, subject: Option<&str>) -> bool {
        subject.is_some() && self.subject.as_deref() == subject
    }

    /// Whether it is `subject`'s and some drive on it needs the person's records.
    #[must_use]
    pub fn is_for(&self, subject: Option<&str>) -> bool {
        self.is_of(subject)
            && self
                .drives
                .values()
                .any(|place| !matches!(place, Place::Elsewhere { .. }))
    }

    /// Whether every drive on it is `server`'s.
    fn is_on(&self, server: &str) -> bool {
        let server = keeper_files_api::roles::normalize_origin(server);
        self.drives.keys().all(|reference| {
            FilesRef::parse(reference).is_some_and(|reference| reference.server == server)
        })
    }

    /// Whether what arrives in some drive is transcribed here.
    #[must_use]
    pub fn any_on(&self) -> bool {
        self.drives.values().any(|place| *place == Place::On)
    }

    /// Whether some drive waits for the records.
    #[must_use]
    pub fn any_asked(&self) -> bool {
        self.drives
            .values()
            .any(|place| matches!(place, Place::Asked { .. }))
    }

    /// Whether what arrives in the drive whose id is `drive` is transcribed here.
    #[must_use]
    pub fn has(&self, drive: &str) -> bool {
        self.drives
            .iter()
            .filter(|(_, place)| **place == Place::On)
            .filter_map(|(raw, _)| FilesRef::parse(raw))
            .any(|reference| reference.drive_id() == drive)
    }

    /// The list after `subject` put `reference` at `place`, or took it off. What stood
    /// there of somebody else goes.
    #[must_use]
    pub fn after(self, subject: &str, actor: &str, reference: &str, place: Option<Place>) -> Self {
        let mut list = if self.is_of(Some(subject)) {
            self
        } else {
            Self::default()
        };
        match place {
            Some(place) => list.drives.insert(reference.to_owned(), place),
            None => list.drives.remove(reference),
        };
        Self {
            subject: Some(subject.to_owned()),
            actor: actor.to_owned(),
            ..list
        }
    }

    /// [`Self::after`] the switch was turned where the records are not here.
    #[must_use]
    pub fn asking(self, subject: &str, actor: &str, reference: &str, on: bool) -> Self {
        let place = self
            .is_of(Some(subject))
            .then(|| self.drives.get(reference));
        let place = match (on, place.flatten()) {
            (false, _) => None,
            (true, Some(Place::On)) => Some(Place::On),
            (true, Some(Place::Asked { over })) => Some(Place::Asked { over: *over }),
            (true, Some(Place::Elsewhere { .. })) => Some(Place::Asked { over: true }),
            (true, None) => Some(Place::Asked { over: false }),
        };
        self.after(subject, actor, reference, place)
    }

    /// The drives turned on here, for the preview's rows; each with why it does not run
    /// now, where that is so. `all_wait`: why none of them does.
    #[must_use]
    pub fn turned_on(&self, all_wait: Option<&'static str>) -> BTreeMap<String, Option<String>> {
        self.drives
            .iter()
            .filter_map(|(reference, place)| {
                let waits = match place {
                    Place::Elsewhere { .. } => return None,
                    _ if all_wait.is_some() => all_wait,
                    Place::Asked { .. } => Some(WAITS_FOR_ACCOUNT),
                    Place::On => None,
                };
                Some((reference.clone(), waits.map(str::to_owned)))
            })
            .collect()
    }
}

/// Said of a drive turned on here while nobody is signed in.
pub const WAITS_FOR_SIGN_IN: &str =
    "It waits until you sign in to your account, and then goes on by itself.";

/// Said of a drive just turned on, until the person's records are here, and of those an
/// older keeper transcribed for, until the server has said whose this pairing is.
pub const WAITS_FOR_ACCOUNT: &str = "It starts once your account has answered.";

/// What this device keeps of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    /// No list yet: this keeper has not looked at what was transcribed here before it.
    NotYet,
    List(ArrivalsHere),
}

impl Kept {
    /// Reads it with `get`, one setting of `wire/state.db` by its key. Something that is
    /// no list counts as an empty one: nothing runs by it, and the look was taken.
    ///
    /// # Errors
    ///
    /// A sentence: the store did not answer.
    pub fn read<E: std::fmt::Display>(
        get: impl Fn(&str) -> Result<Option<String>, E>,
    ) -> Result<Self, String> {
        match get(ARRIVALS_HERE).map_err(|error| error.to_string())? {
            Some(raw) => Ok(Self::List(serde_json::from_str(&raw).unwrap_or_else(
                |error| {
                    tracing::warn!(target: "keeper::daemon", %error, "{ARRIVALS_HERE} is not a list; nothing is transcribed by it");
                    ArrivalsHere::default()
                },
            ))),
            None => Ok(Self::NotYet),
        }
    }

    /// Whether a drive on the list needs the person's records.
    #[must_use]
    pub fn needs_records(&self) -> bool {
        match self {
            Self::NotYet => true,
            Self::List(list) => list.any_on() || list.any_asked(),
        }
    }

    /// Whether the replica may keep the person's `settings_owner` rows for the sake of
    /// this list, `subject` being who is signed in here and has this pairing. Before the
    /// one look they stay as an older keeper left them: excluding the unit removes the
    /// very rows the look is for.
    #[must_use]
    pub fn may_hold_records(&self, subject: Option<&str>) -> bool {
        match self {
            Self::NotYet => true,
            Self::List(list) => list.is_for(subject),
        }
    }
}

/// How a replica's policy reads the list: it answers on the replica's own thread, beside
/// whoever writes the store, and what it excludes is gone.
#[derive(Debug, Default)]
pub struct Watch {
    /// There was a list, so the one look is behind.
    listed: std::sync::atomic::AtomicBool,
}

impl Watch {
    /// The list by `read`, asked for again shortly where the store does not answer.
    /// `None`: it still does not, and nothing may be held by it. Before there was a list
    /// that is [`Kept::NotYet`]: excluding the unit would remove what the look is for.
    #[must_use]
    pub fn kept(&self, read: impl Fn() -> Result<Kept, String>) -> Option<Kept> {
        use std::sync::atomic::Ordering::SeqCst;
        for wait in [5, 10, 20, 0] {
            match read() {
                Ok(kept) => {
                    if matches!(kept, Kept::List(_)) {
                        self.listed.store(true, SeqCst);
                    }
                    return Some(kept);
                }
                Err(error) if wait == 0 => {
                    tracing::warn!(target: "keeper::daemon", %error, "which drives are transcribed here is not read just now");
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(wait)),
            }
        }
        (!self.listed.load(SeqCst)).then_some(Kept::NotYet)
    }
}

/// What [`settle`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settled {
    /// Nothing could be looked at: the personal domain is not open yet, or the records an
    /// older keeper asked for have not come. Whatever is held stays.
    NotYet,
    /// Nothing is transcribed by itself here, or it is not known yet to be this
    /// person's.
    Nothing,
    /// These drives are.
    Drives(ArrivalsHere),
}

/// Brings the list up to date with `kept`, `personal` being this device in the person's
/// personal domain, and its server, and `subject` who is signed in here and has this
/// pairing (`None` while that is not certain). The first time it writes down what this
/// device transcribed before; later, whose that is, once it is known. A device that was
/// paired by a code and then signed in is the same actor's, as is one paired anew by a code
/// with the same server: their list goes along. `keep` stores a list.
///
/// # Errors
///
/// A sentence: the records were not read, or the list was not kept.
pub fn settle(
    kept: Kept,
    personal: Option<(&Source, &str)>,
    subject: Option<&str>,
    keep: impl Fn(&ArrivalsHere) -> Result<(), String>,
) -> Result<Settled, String> {
    let mut list = match (kept, personal) {
        (Kept::List(list), _) => list,
        (Kept::NotYet, None) => return Ok(Settled::NotYet),
        (Kept::NotYet, Some((source, _))) => {
            let Some(found) = transcribed_before(source)? else {
                return Ok(Settled::NotYet);
            };
            keep(&found)?;
            found
        }
    };
    if let (Some(subject), Some((source, server))) = (subject, personal) {
        let by_code = by_code(server, &source.actor);
        let unsaid = list.subject.is_none() || list.subject.as_deref() == Some(&*by_code);
        if (unsaid || (subject == by_code && list.is_on(server)))
            && !list.drives.is_empty()
            && source.actor == list.actor
            && !list.is_of(Some(subject))
        {
            list.subject = Some(subject.to_owned());
            keep(&list)?;
        }
    }
    Ok(if list.is_for(subject) {
        Settled::Drives(list)
    } else {
        Settled::Nothing
    })
}

/// Whose a list is on a device paired with `server` by a code: the actor's it is paired
/// as, whoever is signed in to the account.
#[must_use]
pub fn by_code(server: &str, actor: &str) -> String {
    keeper_core::org_account::session::preview_manual_subject_hash(server, actor)
}

/// What an older keeper transcribed by itself on this device: the drives the person's
/// records, as they lie here, name it for. `None` while records it asked for are on their
/// way, as after a change of their tables.
fn transcribed_before(source: &Source) -> Result<Option<ArrivalsHere>, String> {
    let sentence = |error: &dyn std::fmt::Display| error.to_string();
    let granted = source
        .replica
        .granted(VALUES, "settings_owner")
        .map_err(|error| sentence(&error))?;
    if !granted.contains(&source.actor) {
        let unit = keeper_ports::Unit::of("settings_owner", &source.actor);
        let awaited = source.replica.awaited(&unit);
        let awaited = awaited.map_err(|error| sentence(&error))?;
        return Ok((!awaited).then(ArrivalsHere::default));
    }
    let Some(device) = device::devices(source.replica.as_ref(), &source.actor)
        .map_err(|error| sentence(&error))?
        .into_iter()
        .find(|row| row.client_id == source.client)
        .map(|row| row.device_id)
    else {
        return Ok(Some(ArrivalsHere::default()));
    };
    let drives: BTreeMap<String, Place> =
        transcriber::words(&Settings::linked(source.clone(), device.clone()))
            .map_err(|error| sentence(&error))?
            .into_iter()
            .filter(|(_, words)| transcriber::named(words) == Some(device.as_str()))
            .map(|(drive, _)| (drive, Place::On))
            .collect();
    if drives.is_empty() {
        return Ok(Some(ArrivalsHere::default()));
    }
    Ok(Some(ArrivalsHere {
        subject: None,
        actor: source.actor.clone(),
        device,
        machine: None,
        drives,
    }))
}

/// Writes this device's record for the drives that waited for the person's records, and
/// gives the list as it then stands; `None` while there is nothing to do or the records
/// are not here. A drive another device has stays with that one, unless the person knew.
///
/// # Errors
///
/// A sentence: the records were not read, or the word was refused. The drive still waits.
pub fn fulfil(
    list: &ArrivalsHere,
    source: &Source,
    this: &ThisDevice,
    now_ms: i64,
) -> Result<Option<ArrivalsHere>, String> {
    if !list.any_asked() || source.actor != list.actor {
        return Ok(None);
    }
    let granted = source
        .replica
        .granted(VALUES, "settings_owner")
        .map_err(|error| error.to_string())?;
    if !granted.contains(&source.actor) {
        return Ok(None);
    }
    let Some((settings, bound)) = moved::link_preserving_machine(source.clone(), this, now_ms)
        .map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    let words = transcriber::words(&settings).map_err(|error| error.to_string())?;
    let names: BTreeMap<String, String> = device::devices(source.replica.as_ref(), &source.actor)
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|row| (row.device_id, row.name))
        .collect();
    let mut after = list.clone();
    after.device = bound.device_id;
    for (reference, place) in &mut after.drives {
        let Place::Asked { over } = place else {
            continue;
        };
        let other = words
            .get(reference)
            .and_then(|words| transcriber::named(words))
            .filter(|named| *named != after.device && !*over);
        *place = if let Some(other) = other {
            let name = names.get(other).filter(|name| !name.is_empty());
            Place::Elsewhere {
                name: name.cloned().unwrap_or_else(|| "another device".to_owned()),
            }
        } else {
            transcriber::say(&settings, reference, true, now_ms)
                .map_err(|error| error.to_string())?;
            Place::On
        };
    }
    Ok(Some(after))
}

/// Asks for the person's records where the list needs them and they are not here:
/// subscribes the unit and has it pulled. `true` where it had to.
///
/// # Errors
///
/// A sentence: the replica refused.
pub fn hold_records(source: &Source) -> Result<bool, String> {
    let granted = source
        .replica
        .granted(VALUES, "settings_owner")
        .map_err(|error| error.to_string())?;
    if granted.contains(&source.actor) {
        return Ok(false);
    }
    source
        .replica
        .subscribe(keeper_ports::Unit::of("settings_owner", &source.actor))
        .map_err(|error| error.to_string())?;
    Ok(true)
}

impl StateStore {
    /// This device's list of the drives it transcribes what arrives in.
    ///
    /// # Errors
    ///
    /// As [`Kept::read`].
    pub fn arrivals_here(&self) -> Result<Kept, String> {
        Kept::read(|key| self.get(key))
    }

    /// Keeps `list`; nothing is written where it stands already.
    ///
    /// # Errors
    ///
    /// The store refused it.
    pub fn set_arrivals_here(&self, list: &ArrivalsHere) -> Result<(), StateError> {
        let text = text(list);
        if self.get(ARRIVALS_HERE)?.as_deref() == Some(text.as_str()) {
            return Ok(());
        }
        self.set(ARRIVALS_HERE, &text)?;
        crate::state::bump_preview_consent_generation();
        Ok(())
    }
}

/// The list as it is stored. It is strings alone, so it always has a text.
pub(crate) fn text(list: &ArrivalsHere) -> String {
    serde_json::to_string(list).unwrap_or_else(|_| "{}".to_owned())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use keeper_ports::Replica as _;

    use super::*;

    fn drive(name: &str) -> String {
        FilesRef::new("https://hq.example", "ana", name).to_string()
    }

    fn carried(subject: Option<&str>) -> ArrivalsHere {
        ArrivalsHere {
            subject: subject.map(str::to_owned),
            actor: "ana".to_owned(),
            device: "01JDESK".to_owned(),
            machine: None,
            drives: BTreeMap::from([(drive("notes"), Place::On)]),
        }
    }

    /// Whose an older keeper's drives are is known only once the server says whose this
    /// pairing is; until then nothing goes by them, and they are not lost.
    #[test]
    fn a_carried_list_waits_for_its_person() {
        let hub = keeper_testkit::hub::Hub::new();
        let (source, _) = hub.source("ana", "ana", "desk.1");
        let (other, _) = hub.source("bob", "bob", "desk.1");
        let kept = RefCell::new(carried(None));
        let settle = |personal: &Source, subject: Option<&str>| {
            let now = kept.borrow().clone();
            settle(
                Kept::List(now),
                Some((personal, "https://hq.example")),
                subject,
                |list| {
                    kept.replace(list.clone());
                    Ok(())
                },
            )
            .expect("settled")
        };
        assert_eq!(settle(&source, None), Settled::Nothing);
        assert_eq!(settle(&other, Some("bob")), Settled::Nothing);
        assert_eq!(*kept.borrow(), carried(None), "it still waits");
        assert_eq!(
            settle(&source, Some("ana")),
            Settled::Drives(carried(Some("ana")))
        );
        assert_eq!(settle(&source, Some("bob")), Settled::Nothing);
        assert_eq!(settle(&source, None), Settled::Nothing);

        // Paired by a code, then signed in: the server took the sign-in for this actor.
        let coded = by_code("https://hq.example", "ana");
        kept.replace(carried(Some(&coded)));
        assert_eq!(settle(&other, Some("bob")), Settled::Nothing);
        assert_eq!(
            settle(&source, Some("ana's")),
            Settled::Drives(carried(Some("ana's")))
        );
    }

    /// Before the look the records stay as they were left, and a domain that is not open
    /// yet is no answer; after it they stay for the list's person alone.
    #[test]
    fn records_stay_until_the_look_and_then_for_the_lists_person() {
        let nothing_kept = |_: &ArrivalsHere| Err("nothing is to be kept".to_owned());
        assert_eq!(
            settle(Kept::NotYet, None, Some("ana"), nothing_kept),
            Ok(Settled::NotYet)
        );
        assert!(Kept::NotYet.may_hold_records(None));
        let list = Kept::List(carried(Some("ana")));
        assert!(list.may_hold_records(Some("ana")));
        assert!(!list.may_hold_records(Some("bob")));
        assert!(!list.may_hold_records(None));
        assert!(!Kept::List(ArrivalsHere::default()).may_hold_records(Some("ana")));
        assert!(!Kept::List(carried(None)).may_hold_records(None));
    }

    /// A look that comes before the records an older keeper asked for writes nothing down;
    /// once they are here it finds what this device did. Where none were asked for there
    /// is nothing to wait for.
    #[test]
    fn a_look_waits_for_records_on_their_way() {
        let hub = keeper_testkit::hub::Hub::new();
        let (source, replica) = hub.source("ana", "ana", "desk.1");
        let kept = RefCell::new(None);
        let look = || {
            settle(
                Kept::NotYet,
                Some((&source, "https://hq.example")),
                Some("ana"),
                |list| {
                    kept.replace(Some(list.clone()));
                    Ok(())
                },
            )
        };
        source
            .replica
            .subscribe(keeper_ports::Unit::of("settings_owner", "ana"))
            .expect("asked for");
        assert_eq!(look(), Ok(Settled::NotYet));
        assert_eq!(*kept.borrow(), None);
        replica.sync_now();
        assert_eq!(look(), Ok(Settled::Nothing));
        assert_eq!(kept.take(), Some(ArrivalsHere::default()));

        let (source, _) = hub.source("bob", "bob", "desk.1");
        let never = settle(
            Kept::NotYet,
            Some((&source, "https://hq.example")),
            None,
            |_| Ok(()),
        );
        assert_eq!(never, Ok(Settled::Nothing));
    }

    /// A store that does not answer just now costs the look nothing, and lets nothing be
    /// held once there is a list.
    #[test]
    fn a_policy_reads_past_a_busy_store() {
        let watch = Watch::default();
        let busy = || Err("busy".to_owned());
        assert_eq!(watch.kept(busy), Some(Kept::NotYet));
        let times = std::cell::Cell::new(0);
        let list = Kept::List(carried(Some("ana")));
        let second = || {
            times.set(times.get() + 1);
            if times.get() < 2 {
                return Err("busy".to_owned());
            }
            Ok(list.clone())
        };
        assert_eq!(watch.kept(second), Some(list.clone()));
        assert_eq!(
            watch.kept(busy),
            None,
            "by a list that was there nothing is guessed"
        );
    }

    /// A store that cannot be read is an error, never a missing list; what is no list is an
    /// empty one, by which nothing runs.
    #[test]
    fn a_broken_list_is_no_list() {
        let read = |raw: Option<&str>| {
            Kept::read(|key| {
                assert_eq!(key, ARRIVALS_HERE);
                Ok::<_, String>(raw.map(str::to_owned))
            })
        };
        assert_eq!(read(None), Ok(Kept::NotYet));
        let list = carried(Some("ana"));
        assert_eq!(read(Some(&text(&list))), Ok(Kept::List(list)));
        assert_eq!(read(Some("yes")), Ok(Kept::List(ArrivalsHere::default())));
        assert!(Kept::read(|_| Err::<Option<String>, _>("the disk")).is_err());
    }

    /// A switch changes its own drive, and nothing of another person's stays under it.
    #[test]
    fn a_switch_keeps_the_persons_other_drives() {
        let on = Some(Place::On);
        let list = carried(Some("ana")).after("ana", "ana", &drive("work"), on.clone());
        assert!(list.has(&FilesRef::new("https://hq.example", "ana", "work").drive_id()));
        assert_eq!(list.drives.len(), 2);
        let list = list.after("ana", "ana", &drive("notes"), None);
        assert_eq!(list.drives, BTreeMap::from([(drive("work"), Place::On)]));
        let bobs = list.after("bob", "bob", &drive("notes"), on);
        assert_eq!(bobs.drives, BTreeMap::from([(drive("notes"), Place::On)]));
        assert!(!bobs.is_for(Some("ana")));
    }

    /// Turned on without the records here, a drive waits; one another device has is not
    /// taken from it until the person turns it on again, and needs no records meanwhile.
    #[test]
    fn a_switch_waits_for_the_records_and_takes_nothing_unasked() {
        let at = |list: &ArrivalsHere| list.drives.get(&drive("notes")).cloned();
        let turn = |list: ArrivalsHere, on| list.asking("ana", "ana", &drive("notes"), on);
        let list = turn(ArrivalsHere::default(), true);
        assert_eq!(at(&list), Some(Place::Asked { over: false }));
        assert!(list.is_for(Some("ana")) && list.any_asked() && !list.any_on());
        assert_eq!(turn(list.clone(), true), list, "twice is once");
        assert_eq!(at(&turn(list.clone(), false)), None);

        let name = "studio".to_owned();
        let place = Some(Place::Elsewhere { name });
        let there = list.after("ana", "ana", &drive("notes"), place);
        assert!(!there.is_for(Some("ana")) && there.is_of(Some("ana")));
        assert_eq!(at(&turn(there, true)), Some(Place::Asked { over: true }));
        let kept = turn(carried(Some("ana")), true);
        assert_eq!(at(&kept), Some(Place::On), "what runs goes on");
    }
}
