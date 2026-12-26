//! What the river map keeps for the person on this device (epic-journey-places,
//! JP/AD-2; MW/AD-3): what they pinned, with a flag on its banks or without, the
//! searches they kept, the command of each of these, and the notices they have
//! seen. One document, kept as JSON under `ui.journey_places` in the device's
//! own `settings` table; it never travels and no file sets it.
//!
//! Every window of keeper shows the same document, so a window never sends the
//! whole of it back: it sends one [`JourneyPlacesChangeVm`], and [`apply`] is the
//! only thing that writes. The bounds are here too, because a window of the map
//! shows what other people and agents wrote: a page that went wrong must not grow
//! the document without end.
//!
//! Pure rules over the stored text. The shell holds the lock, reads and writes
//! the row and tells the windows (`keeper/src/journey_places.rs`). They live in
//! this crate and not in keeper-core, whose list of modules is frozen
//! (`bun run check:core-frozen`).
//!
//! [`apply`]: JourneyPlacesVm::apply

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::journey_command::{admits, command_of, free};

/// The flags there is room for on the banks.
pub const SLOTS: usize = 5;
/// The pins without a flag.
pub const MORE_MAX: usize = 200;
/// The searches kept.
pub const SEARCHES_MAX: usize = 64;
/// The bytes of one search's question, as JSON.
pub const QUESTION_MAX: usize = 20 * 1024;
/// The links one search remembers from the last look at it.
pub const KNOWN_MAX: usize = 400;
/// The notices remembered as seen; the oldest go first.
pub const SEEN_MAX: usize = 500;
/// The characters of a title or a name.
pub const TITLE_MAX: usize = 200;
/// The bytes of an id or a link. A notice about a file is named by its path, and
/// a path may be 4096 bytes long.
pub const REFERENCE_MAX: usize = 5 * 1024;

/// One flag of the river map: a feature, a node by its link, or a saved search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum JourneyPinVm {
    Place {
        id: String,
    },
    Node {
        link: String,
        title: String,
        folder: bool,
    },
    Search {
        id: String,
    },
}

/// A search the person kept. `question` is the map's own value, carried and never read by Rust.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JourneySavedSearchVm {
    pub id: String,
    pub name: String,
    #[ts(type = "unknown")]
    pub question: serde_json::Value,
    #[ts(type = "number")]
    pub saved_at_ms: i64,
    pub known: Option<Vec<String>>,
}

/// What keeper keeps of the river map for the person on this device: five flag slots, what is pinned
/// without a flag, the saved searches, the command of each saved thing, and the notices acknowledged
/// with when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JourneyPlacesVm {
    pub pins: Vec<Option<JourneyPinVm>>,
    /// What is pinned without a flag, in the order it was pinned. A pin is here or in a slot, never
    /// in both.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<JourneyPinVm>>")]
    pub more: Vec<JourneyPinVm>,
    pub searches: Vec<JourneySavedSearchVm>,
    /// The command of each saved thing, without its slash, by the thing's key: `place:<id>`,
    /// `node:<link>` or `search:<id>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional, type = "{ [key in string]?: string }")]
    pub commands: BTreeMap<String, String>,
    #[ts(type = "{ [key in string]?: number }")]
    pub seen: BTreeMap<String, i64>,
}

/// One change of [`JourneyPlacesVm`], applied in one step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export)]
pub enum JourneyPlacesChangeVm {
    Pin {
        slot: u32,
        pin: JourneyPinVm,
    },
    /// Its flag comes down and it is pinned no more.
    Unpin {
        slot: u32,
    },
    /// Its flag comes down and it stays pinned.
    Lower {
        slot: u32,
    },
    /// Pinned without a flag; nothing moves where it is pinned already.
    PinMore {
        pin: JourneyPinVm,
    },
    /// Pinned no more, where it had no flag.
    UnpinMore {
        pin: JourneyPinVm,
    },
    /// The command of the saved thing with the key `of`; an empty `name` makes one of its title again.
    Command {
        of: String,
        name: String,
    },
    KeepSearch {
        search: JourneySavedSearchVm,
    },
    ForgetSearch {
        id: String,
    },
    See {
        notices: Vec<String>,
        #[ts(type = "number")]
        at_ms: i64,
    },
}

/// Why a change was not made, as the sentence the map shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("There is room for five flags on the bank. Take one down first.")]
    NoSlot,
    #[error("There is room for 200 pins without a flag. Unpin one first.")]
    PinsFull,
    #[error("That search is not kept any more, so it cannot be pinned.")]
    SearchGone,
    #[error("keeper keeps up to 64 searches. Forget one first.")]
    SearchesFull,
    #[error("This search is too long to keep.")]
    QuestionTooLong,
    #[error("This search found more than keeper can remember of it.")]
    KnownTooMany,
    #[error("A kept search needs a name.")]
    NoName,
    #[error("keeper cannot keep this: what it leads to has no usable address.")]
    BadReference,
    #[error("This is not saved any more, so it has no command.")]
    NotSaved,
    #[error("A command is up to 40 letters from a to z, digits and dashes, and begins with a letter or a digit.")]
    CommandForm,
    #[error("Something else you saved has this command.")]
    CommandTaken,
    #[error("keeper has a command of this name itself.")]
    CommandOwn,
}

impl Default for JourneyPlacesVm {
    /// The first document: the flags a person finds on the bank before they chose
    /// any (EXPERIENCE.md, *Flags*), and an empty slot to choose for.
    fn default() -> Self {
        let place = |id: &str| Some(JourneyPinVm::Place { id: id.to_owned() });
        Self {
            pins: vec![
                place("recordings"),
                place("messages"),
                place("settings"),
                place("notifications"),
                None,
            ],
            more: Vec::new(),
            searches: Vec::new(),
            commands: BTreeMap::new(),
            seen: BTreeMap::new(),
        }
    }
}

impl JourneyPlacesVm {
    /// The document `stored` holds. Nothing stored, or something that does not
    /// read, is the first document: a damaged row is logged and never keeps the
    /// person from their map. The row itself is left until the next change.
    ///
    /// `own` are the slash commands keeper has itself: no saved thing has one of them.
    #[must_use]
    pub fn read(stored: Option<&str>, own: &[String]) -> Self {
        let mut kept = Self::stored(stored);
        kept.settle_commands(own);
        kept
    }

    fn stored(stored: Option<&str>) -> Self {
        let Some(stored) = stored else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(stored) {
            Ok(mut kept) => {
                kept.pins.resize(SLOTS, None);
                kept
            }
            Err(error) => {
                // The category and the place in the text, never the text.
                tracing::warn!(
                    category = ?error.classify(),
                    column = error.column(),
                    "river map: what was kept does not read; the first flags stand again"
                );
                Self::default()
            }
        }
    }

    /// Make one change, whole or not at all. `own` as in [`Self::read`].
    pub fn apply(&mut self, change: JourneyPlacesChangeVm, own: &[String]) -> Result<(), Refused> {
        self.make(change, own)?;
        self.settle_commands(own);
        Ok(())
    }

    fn make(&mut self, change: JourneyPlacesChangeVm, own: &[String]) -> Result<(), Refused> {
        match change {
            JourneyPlacesChangeVm::Pin { slot, pin } => {
                let slot = self.slot(slot)?;
                let pin = self.checked(pin)?;
                let gives_way = self.pins[slot]
                    .clone()
                    .filter(|there| !there.same_place(&pin));
                let was_without = self.more.iter().any(|kept| kept.same_place(&pin));
                if gives_way.is_some() && !was_without && self.more.len() >= MORE_MAX {
                    return Err(Refused::PinsFull);
                }
                // A place is pinned once: put up elsewhere, it leaves where it was.
                for kept in &mut self.pins {
                    if kept.as_ref().is_some_and(|kept| kept.same_place(&pin)) {
                        *kept = None;
                    }
                }
                self.more.retain(|kept| !kept.same_place(&pin));
                // What had the slot loses its flag, not its pin.
                self.more.extend(gives_way);
                self.pins[slot] = Some(pin);
            }
            JourneyPlacesChangeVm::Unpin { slot } => {
                let slot = self.slot(slot)?;
                self.pins[slot] = None;
            }
            JourneyPlacesChangeVm::Lower { slot } => {
                let slot = self.slot(slot)?;
                if self.pins[slot].is_some() && self.more.len() >= MORE_MAX {
                    return Err(Refused::PinsFull);
                }
                self.more.extend(self.pins[slot].take());
            }
            JourneyPlacesChangeVm::PinMore { pin } => {
                let pin = self.checked(pin)?;
                let full = self.more.len() >= MORE_MAX;
                let there = self
                    .pins
                    .iter_mut()
                    .flatten()
                    .chain(&mut self.more)
                    .find(|kept| kept.same_place(&pin));
                match there {
                    // As it is called now.
                    Some(kept) => *kept = pin,
                    None if full => return Err(Refused::PinsFull),
                    None => self.more.push(pin),
                }
            }
            JourneyPlacesChangeVm::UnpinMore { pin } => {
                self.more.retain(|kept| !kept.same_place(&pin));
            }
            JourneyPlacesChangeVm::Command { of, name } => self.name_command(of, &name, own)?,
            JourneyPlacesChangeVm::KeepSearch { mut search } => {
                reference(&search.id)?;
                search.name = title(&search.name);
                if search.name.is_empty() {
                    return Err(Refused::NoName);
                }
                if search.question.to_string().len() > QUESTION_MAX {
                    return Err(Refused::QuestionTooLong);
                }
                if let Some(known) = &search.known {
                    if known.len() > KNOWN_MAX {
                        return Err(Refused::KnownTooMany);
                    }
                    known.iter().try_for_each(|link| reference(link))?;
                }
                // Replaced where it stands: looking at a search must not move it in the list.
                let full = self.searches.len() >= SEARCHES_MAX;
                match self.searches.iter_mut().find(|kept| kept.id == search.id) {
                    Some(kept) => *kept = search,
                    None if full => return Err(Refused::SearchesFull),
                    None => self.searches.push(search),
                }
            }
            JourneyPlacesChangeVm::ForgetSearch { id } => {
                self.searches.retain(|kept| kept.id != id);
                let gone = JourneyPinVm::Search { id };
                for kept in &mut self.pins {
                    if kept.as_ref() == Some(&gone) {
                        *kept = None;
                    }
                }
                self.more.retain(|kept| *kept != gone);
            }
            JourneyPlacesChangeVm::See { notices, at_ms } => {
                notices.iter().try_for_each(|id| reference(id))?;
                self.seen
                    .extend(notices.into_iter().map(|notice| (notice, at_ms)));
                self.forget_oldest_seen();
            }
        }
        Ok(())
    }

    fn slot(&self, slot: u32) -> Result<usize, Refused> {
        usize::try_from(slot)
            .ok()
            .filter(|slot| *slot < SLOTS)
            .ok_or(Refused::NoSlot)
    }

    /// `pin` as it is kept, or why it is not.
    fn checked(&self, pin: JourneyPinVm) -> Result<JourneyPinVm, Refused> {
        match pin {
            JourneyPinVm::Place { ref id } => reference(id).map(|()| pin),
            JourneyPinVm::Node {
                link,
                title: said,
                folder,
            } => {
                reference(&link)?;
                Ok(JourneyPinVm::Node {
                    link,
                    title: title(&said),
                    folder,
                })
            }
            JourneyPinVm::Search { ref id } => {
                if self.searches.iter().any(|kept| kept.id == *id) {
                    Ok(pin)
                } else {
                    Err(Refused::SearchGone)
                }
            }
        }
    }

    /// Everything saved with what it is called: the flags, what is pinned without one, the searches.
    fn saved(&self) -> Vec<(String, String)> {
        let pinned = self.pins.iter().flatten().chain(&self.more);
        let mut saved: Vec<(String, String)> = pinned
            .filter_map(|pin| {
                let title = match pin {
                    JourneyPinVm::Place { id } => id.clone(),
                    JourneyPinVm::Node { title, folder, .. } if *folder => title.clone(),
                    JourneyPinVm::Node { title, .. } => without_ending(title).to_owned(),
                    // Among the searches below, by the same key.
                    JourneyPinVm::Search { .. } => return None,
                };
                Some((pin.key(), title))
            })
            .collect();
        saved.extend(self.searches.iter().map(|search| {
            let key = JourneyPinVm::Search {
                id: search.id.clone(),
            }
            .key();
            (key, search.name.clone())
        }));
        saved
    }

    /// Every saved thing has a command, and nothing else has one. A command is made once and kept: it
    /// goes only when what it leads to is saved no more, or when keeper has one of that name itself.
    fn settle_commands(&mut self, own: &[String]) {
        let saved = self.saved();
        let mut kept: BTreeMap<String, String> = BTreeMap::new();
        for (key, _) in &saved {
            let Some(name) = self.commands.remove(key) else {
                continue;
            };
            if admits(&name) && !own.contains(&name) && !kept.values().any(|one| *one == name) {
                kept.insert(key.clone(), name);
            }
        }
        for (key, title) in saved {
            if !kept.contains_key(&key) {
                let name = free(&command_of(&title), |name| {
                    own.iter().any(|one| one == name) || kept.values().any(|one| one == name)
                });
                kept.insert(key, name);
            }
        }
        self.commands = kept;
    }

    fn name_command(&mut self, of: String, name: &str, own: &[String]) -> Result<(), Refused> {
        if !self.saved().iter().any(|(key, _)| *key == of) {
            return Err(Refused::NotSaved);
        }
        let name = name.trim();
        let name = name.strip_prefix('/').unwrap_or(name).to_ascii_lowercase();
        if name.is_empty() {
            self.commands.remove(&of);
            return Ok(());
        }
        if !admits(&name) {
            return Err(Refused::CommandForm);
        }
        if own.contains(&name) {
            return Err(Refused::CommandOwn);
        }
        if self
            .commands
            .iter()
            .any(|(key, kept)| *key != of && *kept == name)
        {
            return Err(Refused::CommandTaken);
        }
        self.commands.insert(of, name);
        Ok(())
    }

    fn forget_oldest_seen(&mut self) {
        let over = self.seen.len().saturating_sub(SEEN_MAX);
        if over == 0 {
            return;
        }
        let mut by_age: Vec<(i64, String)> = self
            .seen
            .iter()
            .map(|(notice, at)| (*at, notice.clone()))
            .collect();
        by_age.sort_unstable();
        for (_, notice) in by_age.into_iter().take(over) {
            self.seen.remove(&notice);
        }
    }
}

impl JourneyPinVm {
    /// Whether both lead to the same place, whatever a node was called then.
    fn same_place(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Node { link: a, .. }, Self::Node { link: b, .. }) => a == b,
            _ => self == other,
        }
    }

    /// What a saved thing is known by, as the map writes it (`pinKey`).
    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::Place { id } => format!("place:{id}"),
            Self::Node { link, .. } => format!("node:{link}"),
            Self::Search { id } => format!("search:{id}"),
        }
    }
}

/// A file's title without the ending of its name: `Plan.pdf` is `Plan`.
fn without_ending(title: &str) -> &str {
    match title.rsplit_once('.') {
        Some((name, ending))
            if !name.trim().is_empty()
                && (1..=5).contains(&ending.len())
                && ending.bytes().all(|byte| byte.is_ascii_alphanumeric())
                && !ending.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            name
        }
        _ => title,
    }
}

/// A title is a label: one that is too long is cut, not refused.
pub(crate) fn title(said: &str) -> String {
    said.trim().chars().take(TITLE_MAX).collect()
}

/// An id or a link is an address: one that would have to be cut leads nowhere.
pub(crate) fn reference(said: &str) -> Result<(), Refused> {
    if said.is_empty() || said.len() > REFERENCE_MAX {
        Err(Refused::BadReference)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The commands keeper has itself, as the shell gives them.
    fn own() -> Vec<String> {
        vec!["nixi".to_owned(), "recording".to_owned()]
    }

    trait Does {
        fn does(&mut self, change: JourneyPlacesChangeVm) -> Result<(), Refused>;
    }

    impl Does for JourneyPlacesVm {
        fn does(&mut self, change: JourneyPlacesChangeVm) -> Result<(), Refused> {
            self.apply(change, &own())
        }
    }

    fn first() -> JourneyPlacesVm {
        JourneyPlacesVm::read(None, &own())
    }

    fn place(id: &str) -> JourneyPinVm {
        JourneyPinVm::Place { id: id.to_owned() }
    }

    fn node(link: &str, title: &str) -> JourneyPinVm {
        JourneyPinVm::Node {
            link: link.to_owned(),
            title: title.to_owned(),
            folder: false,
        }
    }

    fn search(id: &str) -> JourneySavedSearchVm {
        JourneySavedSearchVm {
            id: id.to_owned(),
            name: id.to_owned(),
            question: json!({ "text": id, "how": "best" }),
            saved_at_ms: 1,
            known: None,
        }
    }

    fn see(notices: impl IntoIterator<Item = String>, at_ms: i64) -> JourneyPlacesChangeVm {
        JourneyPlacesChangeVm::See {
            notices: notices.into_iter().collect(),
            at_ms,
        }
    }

    /// Applies `change` and expects it refused with nothing moved.
    fn refused(kept: &JourneyPlacesVm, change: JourneyPlacesChangeVm) -> Refused {
        let mut after = kept.clone();
        let why = after.does(change).expect_err("refused");
        assert_eq!(&after, kept, "a refused change moves nothing");
        why
    }

    /// The window's own spelling of a document and of every change, as
    /// `src/lib/ipc/gen` names them.
    #[test]
    fn the_wire_shapes_are_the_maps() {
        let text = json!({
            "pins": [
                { "kind": "place", "id": "recordings" },
                { "kind": "node", "link": "keeper://d/a/node/n", "title": "Plan", "folder": true },
                { "kind": "search", "id": "s1" },
                null,
                null,
            ],
            "searches": [
                { "id": "s1", "name": "harbor", "question": { "text": "harbor" },
                  "savedAtMs": 1_766_000_000_000_i64, "known": ["keeper://d/a/node/n"] },
                { "id": "s2", "name": "new", "question": {}, "savedAtMs": 0, "known": null },
            ],
            "more": [{ "kind": "place", "id": "calendar" }],
            "commands": {
                "place:recordings": "tapes",
                "place:calendar": "calendar",
                "node:keeper://d/a/node/n": "plan",
                "search:s1": "harbor",
                "search:s2": "new",
            },
            "seen": { "job:7": 1_766_000_000_000_i64 },
        });
        let kept = JourneyPlacesVm::read(Some(&text.to_string()), &own());
        assert_eq!(kept.pins[0], Some(place("recordings")));
        assert_eq!(serde_json::to_value(&kept).expect("json"), text);
        for change in [
            json!({ "kind": "pin", "slot": 4, "pin": { "kind": "place", "id": "sync" } }),
            json!({ "kind": "unpin", "slot": 0 }),
            json!({ "kind": "lower", "slot": 0 }),
            json!({ "kind": "pinMore", "pin": { "kind": "place", "id": "sync" } }),
            json!({ "kind": "unpinMore", "pin": { "kind": "place", "id": "sync" } }),
            json!({ "kind": "command", "of": "place:sync", "name": "s" }),
            json!({ "kind": "keepSearch", "search": text["searches"][0] }),
            json!({ "kind": "forgetSearch", "id": "s1" }),
            json!({ "kind": "see", "notices": ["job:7"], "atMs": 5 }),
        ] {
            let read: JourneyPlacesChangeVm =
                serde_json::from_value(change.clone()).expect("a change");
            assert_eq!(serde_json::to_value(&read).expect("json"), change);
        }
    }

    #[test]
    fn the_first_document_stands_for_nothing_and_for_what_does_not_read() {
        let first = first();
        assert_eq!(first.pins.len(), SLOTS);
        assert_eq!(first.pins[4], None);
        assert_eq!(first.pins.iter().flatten().count(), 4);
        for damaged in [
            None,
            Some(""),
            Some("not json"),
            Some("[]"),
            Some("{\"pins\":7,\"searches\":[],\"seen\":{}}"),
            Some("{\"pins\":[]"),
        ] {
            assert_eq!(JourneyPlacesVm::read(damaged, &own()), first, "{damaged:?}");
        }
        // A document of another length of bank still has its five slots.
        let short = JourneyPlacesVm::read(
            Some("{\"pins\":[null],\"searches\":[],\"seen\":{}}"),
            &own(),
        );
        assert_eq!(short.pins, vec![None; SLOTS]);
    }

    #[test]
    fn a_slot_keeps_its_place_and_there_is_no_sixth() {
        let mut kept = first();
        kept.does(JourneyPlacesChangeVm::Unpin { slot: 1 })
            .expect("taken down");
        assert_eq!(kept.pins[0], Some(place("recordings")));
        assert_eq!(kept.pins[1], None);
        assert_eq!(kept.pins[2], Some(place("settings")));
        for slot in [5, 6, u32::MAX] {
            let pin = place("sync");
            assert_eq!(
                refused(&kept, JourneyPlacesChangeVm::Pin { slot, pin }),
                Refused::NoSlot
            );
            assert_eq!(
                refused(&kept, JourneyPlacesChangeVm::Unpin { slot }),
                Refused::NoSlot
            );
        }
        assert!(Refused::NoSlot.to_string().ends_with('.'));
    }

    #[test]
    fn a_place_has_one_flag_wherever_it_is_put_up() {
        let mut kept = first();
        kept.does(JourneyPlacesChangeVm::Pin {
            slot: 4,
            pin: place("messages"),
        })
        .expect("moved");
        assert_eq!(kept.pins[1], None);
        assert_eq!(kept.pins[4], Some(place("messages")));
        // The same node under a newer title is the same flag, on its own slot too.
        for (slot, title) in [(1, "Plan"), (0, "Harbor plan"), (0, "Harbor plan, 2nd")] {
            kept.does(JourneyPlacesChangeVm::Pin {
                slot,
                pin: node("keeper://d/a/node/n", title),
            })
            .expect("pinned");
        }
        assert_eq!(kept.pins[1], None);
        assert_eq!(
            kept.pins[0],
            Some(node("keeper://d/a/node/n", "Harbor plan, 2nd"))
        );
    }

    #[test]
    fn a_long_title_is_cut_and_a_long_address_refused() {
        let mut kept = first();
        kept.does(JourneyPlacesChangeVm::Pin {
            slot: 4,
            pin: node("keeper://d/a/node/n", &"ż".repeat(TITLE_MAX + 50)),
        })
        .expect("pinned");
        assert_eq!(
            kept.pins[4],
            Some(node("keeper://d/a/node/n", &"ż".repeat(TITLE_MAX)))
        );
        for link in [String::new(), "k".repeat(REFERENCE_MAX + 1)] {
            assert_eq!(
                refused(
                    &kept,
                    JourneyPlacesChangeVm::Pin {
                        slot: 4,
                        pin: node(&link, "n"),
                    }
                ),
                Refused::BadReference
            );
        }
    }

    #[test]
    fn a_kept_search_stays_where_it_is_and_takes_its_flag_with_it() {
        let mut kept = first();
        for id in ["a", "b"] {
            kept.does(JourneyPlacesChangeVm::KeepSearch { search: search(id) })
                .expect("kept");
        }
        let pin = JourneyPinVm::Search { id: "a".to_owned() };
        kept.does(JourneyPlacesChangeVm::Pin {
            slot: 4,
            pin: pin.clone(),
        })
        .expect("pinned");
        let looked = JourneySavedSearchVm {
            known: Some(vec!["keeper://d/a/node/n".to_owned()]),
            ..search("a")
        };
        kept.does(JourneyPlacesChangeVm::KeepSearch {
            search: looked.clone(),
        })
        .expect("looked at");
        assert_eq!(kept.searches, vec![looked, search("b")]);
        kept.does(JourneyPlacesChangeVm::ForgetSearch { id: "a".to_owned() })
            .expect("forgotten");
        assert_eq!(kept.searches, vec![search("b")]);
        assert_eq!(kept.pins[4], None);
        assert_eq!(
            refused(&kept, JourneyPlacesChangeVm::Pin { slot: 4, pin }),
            Refused::SearchGone
        );
    }

    #[test]
    fn searches_are_bounded() {
        let mut kept = first();
        let keep = |search| JourneyPlacesChangeVm::KeepSearch { search };
        for index in 0..SEARCHES_MAX {
            kept.does(keep(search(&index.to_string()))).expect("kept");
        }
        assert_eq!(
            refused(&kept, keep(search("one more"))),
            Refused::SearchesFull
        );
        // One of the kept ones may still change.
        kept.does(keep(search("0"))).expect("replaced");

        let long = JourneySavedSearchVm {
            question: json!({ "text": "x".repeat(21 * 1024) }),
            ..search("0")
        };
        assert_eq!(refused(&kept, keep(long)), Refused::QuestionTooLong);
        let fits = JourneySavedSearchVm {
            question: json!({ "text": "x".repeat(19 * 1024) }),
            ..search("0")
        };
        kept.does(keep(fits)).expect("fits");

        let link = "keeper://d/a/node/n".to_owned();
        let mut known = JourneySavedSearchVm {
            known: Some(vec![link.clone(); KNOWN_MAX]),
            ..search("0")
        };
        kept.does(keep(known.clone())).expect("fits");
        known.known = Some(vec![link; KNOWN_MAX + 1]);
        assert_eq!(refused(&kept, keep(known)), Refused::KnownTooMany);

        let unnamed = JourneySavedSearchVm {
            name: "  ".to_owned(),
            ..search("0")
        };
        assert_eq!(refused(&kept, keep(unnamed)), Refused::NoName);
    }

    #[test]
    fn the_oldest_seen_goes_first() {
        let mut kept = first();
        // Named so that the order of ids is not the order of ages.
        for index in 0..SEEN_MAX {
            let id = format!("n{:03}", 999 - index);
            kept.does(see([id], i64::try_from(index).expect("small")))
                .expect("seen");
        }
        assert_eq!(kept.seen.len(), SEEN_MAX);
        // Seen again: no longer the oldest.
        kept.does(see(["n999".to_owned()], 10_000)).expect("again");
        kept.does(see(["one more".to_owned()], 10_001))
            .expect("the 501st");
        assert_eq!(kept.seen.len(), SEEN_MAX);
        assert!(!kept.seen.contains_key("n998"), "the oldest is gone");
        assert!(kept.seen.contains_key("n999"));
        assert_eq!(kept.seen["one more"], 10_001);
        kept.does(see((0..600).map(|n| format!("m{n}")), 20_000))
            .expect("more than fits at once");
        assert_eq!(kept.seen.len(), SEEN_MAX);
    }

    /// Every pin once, with its flag's slot where it has one.
    fn pinned(kept: &JourneyPlacesVm) -> Vec<(Option<usize>, String)> {
        let slots = kept.pins.iter().enumerate();
        slots
            .filter_map(|(slot, pin)| Some((Some(slot), pin.as_ref()?.key())))
            .chain(kept.more.iter().map(|pin| (None, pin.key())))
            .collect()
    }

    #[test]
    fn a_pin_is_with_a_flag_or_without_and_never_twice() {
        let mut kept = first();
        let sync = || place("sync");
        // Into a slot that is taken: what was there keeps its pin.
        kept.does(JourneyPlacesChangeVm::Pin {
            slot: 0,
            pin: sync(),
        })
        .expect("pinned");
        assert_eq!(kept.pins[0], Some(sync()));
        assert_eq!(kept.more, vec![place("recordings")]);
        // Pinned again: it has its flag already.
        let before = kept.clone();
        kept.does(JourneyPlacesChangeVm::PinMore { pin: sync() })
            .expect("nothing to do");
        assert_eq!(kept, before);
        kept.does(JourneyPlacesChangeVm::Lower { slot: 0 })
            .expect("lowered");
        assert_eq!(kept.pins[0], None);
        assert_eq!(kept.more, vec![place("recordings"), sync()]);
        kept.does(JourneyPlacesChangeVm::Lower { slot: 0 })
            .expect("no flag there");
        kept.does(JourneyPlacesChangeVm::Pin {
            slot: 4,
            pin: place("recordings"),
        })
        .expect("a flag again");
        assert_eq!(kept.more, vec![sync()]);
        assert_eq!(pinned(&kept).len(), 5);
        kept.does(JourneyPlacesChangeVm::UnpinMore { pin: sync() })
            .expect("unpinned");
        assert!(kept.more.is_empty());
        // A node is one pin under every title it had.
        for title in ["Plan", "Harbor plan"] {
            kept.does(JourneyPlacesChangeVm::PinMore {
                pin: node("keeper://d/a/node/n", title),
            })
            .expect("pinned");
        }
        assert_eq!(kept.more, vec![node("keeper://d/a/node/n", "Harbor plan")]);
        // A forgotten search is pinned no more, flag or none.
        kept.does(JourneyPlacesChangeVm::KeepSearch {
            search: search("a"),
        })
        .expect("kept");
        kept.does(JourneyPlacesChangeVm::PinMore {
            pin: JourneyPinVm::Search { id: "a".to_owned() },
        })
        .expect("pinned");
        kept.does(JourneyPlacesChangeVm::ForgetSearch { id: "a".to_owned() })
            .expect("forgotten");
        assert_eq!(kept.more.len(), 1);
    }

    #[test]
    fn pins_without_a_flag_are_bounded() {
        let mut kept = first();
        for n in 0..MORE_MAX {
            kept.does(JourneyPlacesChangeVm::PinMore {
                pin: place(&format!("p{n}")),
            })
            .expect("pinned");
        }
        for change in [
            JourneyPlacesChangeVm::PinMore {
                pin: place("one more"),
            },
            JourneyPlacesChangeVm::Lower { slot: 0 },
            JourneyPlacesChangeVm::Pin {
                slot: 0,
                pin: place("one more"),
            },
        ] {
            assert_eq!(refused(&kept, change), Refused::PinsFull);
        }
        // One of them into a taken slot changes places with what was there.
        kept.does(JourneyPlacesChangeVm::Pin {
            slot: 0,
            pin: place("p7"),
        })
        .expect("changed places");
        assert_eq!(kept.more.len(), MORE_MAX);
        assert_eq!(kept.more.last(), Some(&place("recordings")));
    }

    #[test]
    fn everything_saved_has_a_command_and_nothing_else_has() {
        let command = |kept: &JourneyPlacesVm, key: &str| kept.commands.get(key).cloned();
        let mut kept = first();
        assert_eq!(kept.commands.len(), 4);
        assert_eq!(
            command(&kept, "place:recordings").as_deref(),
            Some("recordings")
        );
        // What the first document did not have yet, an older row gets as it is read.
        let older = json!({ "pins": [{ "kind": "place", "id": "nixi" }], "seen": {},
            "searches": [{ "id": "s", "name": "Nixi", "question": {}, "savedAtMs": 0, "known": null }] });
        let older = JourneyPlacesVm::read(Some(&older.to_string()), &own());
        // keeper's own command is keeper's.
        assert_eq!(command(&older, "place:nixi").as_deref(), Some("nixi-2"));
        assert_eq!(command(&older, "search:s").as_deref(), Some("nixi-3"));

        let link = "keeper://d/a/node/n";
        let key = format!("node:{link}");
        kept.does(JourneyPlacesChangeVm::PinMore {
            pin: node(link, "Harbor plan.pdf"),
        })
        .expect("pinned");
        assert_eq!(command(&kept, &key).as_deref(), Some("harbor-plan"));
        kept.does(JourneyPlacesChangeVm::KeepSearch {
            search: JourneySavedSearchVm {
                name: "Harbor plan".to_owned(),
                ..search("s")
            },
        })
        .expect("kept");
        assert_eq!(command(&kept, "search:s").as_deref(), Some("harbor-plan-2"));
        // Made once: neither a new title nor a free name moves it.
        kept.does(JourneyPlacesChangeVm::PinMore {
            pin: node(link, "Quay plan.pdf"),
        })
        .expect("pinned");
        assert_eq!(command(&kept, &key).as_deref(), Some("harbor-plan"));
        kept.does(JourneyPlacesChangeVm::UnpinMore {
            pin: node(link, ""),
        })
        .expect("unpinned");
        assert_eq!(command(&kept, &key), None);
        assert_eq!(command(&kept, "search:s").as_deref(), Some("harbor-plan-2"));
        // A flag taken down to a pin without one keeps its command.
        kept.does(JourneyPlacesChangeVm::Lower { slot: 0 })
            .expect("lowered");
        assert_eq!(
            command(&kept, "place:recordings").as_deref(),
            Some("recordings")
        );
        let stored = serde_json::to_string(&kept).expect("json");
        assert_eq!(JourneyPlacesVm::read(Some(&stored), &own()), kept);
    }

    #[test]
    fn a_person_names_a_command_and_hears_why_not() {
        let mut kept = first();
        let of = || "place:messages".to_owned();
        let name = |of: String, name: &str| JourneyPlacesChangeVm::Command {
            of,
            name: name.to_owned(),
        };
        kept.does(name(of(), " /Post ")).expect("named");
        assert_eq!(kept.commands["place:messages"], "post");
        kept.does(name(of(), "post")).expect("the same again");
        for (wanted, why) in [
            ("settings", Refused::CommandTaken),
            ("/nixi", Refused::CommandOwn),
            ("two words", Refused::CommandForm),
            ("-post", Refused::CommandForm),
        ] {
            assert_eq!(refused(&kept, name(of(), wanted)), why, "{wanted}");
        }
        assert_eq!(
            refused(&kept, name("place:sync".to_owned(), "sync")),
            Refused::NotSaved
        );
        // Nothing written: one of its title again.
        kept.does(name(of(), " ")).expect("as at first");
        assert_eq!(kept.commands["place:messages"], "messages");
    }
}
