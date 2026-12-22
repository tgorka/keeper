//! What the river map keeps for the person on this device (epic-journey-places,
//! JP/AD-2): the flags on its banks, the searches they kept and the notices they
//! have seen. One document, kept as JSON under `ui.journey_places` in the
//! device's own `settings` table; it never travels and no file sets it.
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

/// The flags there is room for on the banks.
pub const SLOTS: usize = 5;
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

/// What keeper keeps of the river map for the person on this device: five flag slots, the saved
/// searches, and the notices acknowledged with when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JourneyPlacesVm {
    pub pins: Vec<Option<JourneyPinVm>>,
    pub searches: Vec<JourneySavedSearchVm>,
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
    Unpin {
        slot: u32,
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
    #[error("That search is not kept any more, so it cannot have a flag.")]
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
            searches: Vec::new(),
            seen: BTreeMap::new(),
        }
    }
}

impl JourneyPlacesVm {
    /// The document `stored` holds. Nothing stored, or something that does not
    /// read, is the first document: a damaged row is logged and never keeps the
    /// person from their map. The row itself is left until the next change.
    #[must_use]
    pub fn read(stored: Option<&str>) -> Self {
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

    /// Make one change, whole or not at all.
    pub fn apply(&mut self, change: JourneyPlacesChangeVm) -> Result<(), Refused> {
        match change {
            JourneyPlacesChangeVm::Pin { slot, pin } => {
                let slot = self.slot(slot)?;
                let pin = self.checked(pin)?;
                // A place has one flag: put up elsewhere, it leaves where it was.
                for kept in &mut self.pins {
                    if kept.as_ref().is_some_and(|kept| kept.same_place(&pin)) {
                        *kept = None;
                    }
                }
                self.pins[slot] = Some(pin);
            }
            JourneyPlacesChangeVm::Unpin { slot } => {
                let slot = self.slot(slot)?;
                self.pins[slot] = None;
            }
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
}

/// A title is a label: one that is too long is cut, not refused.
fn title(said: &str) -> String {
    said.trim().chars().take(TITLE_MAX).collect()
}

/// An id or a link is an address: one that would have to be cut leads nowhere.
fn reference(said: &str) -> Result<(), Refused> {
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
        let why = after.apply(change).expect_err("refused");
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
            "seen": { "job:7": 1_766_000_000_000_i64 },
        });
        let kept = JourneyPlacesVm::read(Some(&text.to_string()));
        assert_eq!(kept.pins[0], Some(place("recordings")));
        assert_eq!(serde_json::to_value(&kept).expect("json"), text);
        for change in [
            json!({ "kind": "pin", "slot": 4, "pin": { "kind": "place", "id": "sync" } }),
            json!({ "kind": "unpin", "slot": 0 }),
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
        let first = JourneyPlacesVm::default();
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
            assert_eq!(JourneyPlacesVm::read(damaged), first, "{damaged:?}");
        }
        // A document of another length of bank still has its five slots.
        let short = JourneyPlacesVm::read(Some("{\"pins\":[null],\"searches\":[],\"seen\":{}}"));
        assert_eq!(short.pins, vec![None; SLOTS]);
    }

    #[test]
    fn a_slot_keeps_its_place_and_there_is_no_sixth() {
        let mut kept = JourneyPlacesVm::default();
        kept.apply(JourneyPlacesChangeVm::Unpin { slot: 1 })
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
        let mut kept = JourneyPlacesVm::default();
        kept.apply(JourneyPlacesChangeVm::Pin {
            slot: 4,
            pin: place("messages"),
        })
        .expect("moved");
        assert_eq!(kept.pins[1], None);
        assert_eq!(kept.pins[4], Some(place("messages")));
        // The same node under a newer title is the same flag, on its own slot too.
        for (slot, title) in [(1, "Plan"), (0, "Harbor plan"), (0, "Harbor plan, 2nd")] {
            kept.apply(JourneyPlacesChangeVm::Pin {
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
        let mut kept = JourneyPlacesVm::default();
        kept.apply(JourneyPlacesChangeVm::Pin {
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
        let mut kept = JourneyPlacesVm::default();
        for id in ["a", "b"] {
            kept.apply(JourneyPlacesChangeVm::KeepSearch { search: search(id) })
                .expect("kept");
        }
        let pin = JourneyPinVm::Search { id: "a".to_owned() };
        kept.apply(JourneyPlacesChangeVm::Pin {
            slot: 4,
            pin: pin.clone(),
        })
        .expect("pinned");
        let looked = JourneySavedSearchVm {
            known: Some(vec!["keeper://d/a/node/n".to_owned()]),
            ..search("a")
        };
        kept.apply(JourneyPlacesChangeVm::KeepSearch {
            search: looked.clone(),
        })
        .expect("looked at");
        assert_eq!(kept.searches, vec![looked, search("b")]);
        kept.apply(JourneyPlacesChangeVm::ForgetSearch { id: "a".to_owned() })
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
        let mut kept = JourneyPlacesVm::default();
        let keep = |search| JourneyPlacesChangeVm::KeepSearch { search };
        for index in 0..SEARCHES_MAX {
            kept.apply(keep(search(&index.to_string()))).expect("kept");
        }
        assert_eq!(
            refused(&kept, keep(search("one more"))),
            Refused::SearchesFull
        );
        // One of the kept ones may still change.
        kept.apply(keep(search("0"))).expect("replaced");

        let long = JourneySavedSearchVm {
            question: json!({ "text": "x".repeat(21 * 1024) }),
            ..search("0")
        };
        assert_eq!(refused(&kept, keep(long)), Refused::QuestionTooLong);
        let fits = JourneySavedSearchVm {
            question: json!({ "text": "x".repeat(19 * 1024) }),
            ..search("0")
        };
        kept.apply(keep(fits)).expect("fits");

        let link = "keeper://d/a/node/n".to_owned();
        let mut known = JourneySavedSearchVm {
            known: Some(vec![link.clone(); KNOWN_MAX]),
            ..search("0")
        };
        kept.apply(keep(known.clone())).expect("fits");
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
        let mut kept = JourneyPlacesVm::default();
        // Named so that the order of ids is not the order of ages.
        for index in 0..SEEN_MAX {
            let id = format!("n{:03}", 999 - index);
            kept.apply(see([id], i64::try_from(index).expect("small")))
                .expect("seen");
        }
        assert_eq!(kept.seen.len(), SEEN_MAX);
        // Seen again: no longer the oldest.
        kept.apply(see(["n999".to_owned()], 10_000)).expect("again");
        kept.apply(see(["one more".to_owned()], 10_001))
            .expect("the 501st");
        assert_eq!(kept.seen.len(), SEEN_MAX);
        assert!(!kept.seen.contains_key("n998"), "the oldest is gone");
        assert!(kept.seen.contains_key("n999"));
        assert_eq!(kept.seen["one more"], 10_001);
        kept.apply(see((0..600).map(|n| format!("m{n}")), 20_000))
            .expect("more than fits at once");
        assert_eq!(kept.seen.len(), SEEN_MAX);
    }
}
