//! Where the person was on the river map (MW/AD-5): one document of this device,
//! kept as JSON under `ui.journey_history` beside what `journey_places` keeps, by
//! the same rules: a window sends one change, [`JourneyHistoryVm::apply`] is the
//! only thing that writes, and the bounds are here. It never travels, no module
//! reads it, and nothing of it is written to a log.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::journey_places::{reference, title, Refused};

/// The visits kept; the oldest go first.
pub const VISITS_MAX: usize = 500;
/// The bytes of a question that was asked, as JSON. A longer one is not written down.
pub const ASKED_MAX: usize = 4 * 1024;

/// What was visited: a feature's stone, a folder or a file by its link, or what was asked.
/// `question` is the map's own value, carried and never read by Rust.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum JourneyVisitedVm {
    Place {
        id: String,
    },
    Node {
        link: String,
        folder: bool,
    },
    Search {
        #[ts(type = "unknown")]
        question: serde_json::Value,
    },
}

/// One visit: what, as it was called then, and when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JourneyVisitVm {
    pub what: JourneyVisitedVm,
    pub title: String,
    #[ts(type = "number")]
    pub at_ms: i64,
}

/// Where the person was, the newest first. While it is `off` it is empty and nothing is written.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct JourneyHistoryVm {
    pub off: bool,
    pub visits: Vec<JourneyVisitVm>,
}

/// One change of [`JourneyHistoryVm`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export)]
pub enum JourneyHistoryChangeVm {
    Visit {
        visit: JourneyVisitVm,
    },
    /// Takes the visits of that moment out.
    Remove {
        #[ts(type = "number")]
        at_ms: i64,
    },
    Empty,
    /// Turned off, it is emptied.
    Turn {
        off: bool,
    },
}

impl JourneyHistoryVm {
    /// The document `stored` holds. What does not read is an empty one, logged without a word of it.
    #[must_use]
    pub fn read(stored: Option<&str>) -> Self {
        let Some(stored) = stored else {
            return Self::default();
        };
        serde_json::from_str(stored).unwrap_or_else(|error| {
            tracing::warn!(
                category = ?error.classify(),
                column = error.column(),
                "river map: the history does not read; it begins anew"
            );
            Self::default()
        })
    }

    /// Make one change, whole or not at all.
    pub fn apply(&mut self, change: JourneyHistoryChangeVm) -> Result<(), Refused> {
        match change {
            JourneyHistoryChangeVm::Visit { visit } => {
                if self.off {
                    return Ok(());
                }
                let visit = checked(visit)?;
                // The same twice in a row is one visit: the later.
                if self
                    .visits
                    .first()
                    .is_some_and(|last| last.what == visit.what)
                {
                    self.visits.remove(0);
                }
                self.visits.insert(0, visit);
                self.visits.truncate(VISITS_MAX);
            }
            JourneyHistoryChangeVm::Remove { at_ms } => {
                self.visits.retain(|visit| visit.at_ms != at_ms);
            }
            JourneyHistoryChangeVm::Empty => self.visits.clear(),
            JourneyHistoryChangeVm::Turn { off } => {
                self.off = off;
                if off {
                    self.visits.clear();
                }
            }
        }
        Ok(())
    }
}

fn checked(visit: JourneyVisitVm) -> Result<JourneyVisitVm, Refused> {
    match &visit.what {
        JourneyVisitedVm::Place { id } => reference(id)?,
        JourneyVisitedVm::Node { link, .. } => reference(link)?,
        JourneyVisitedVm::Search { question } => {
            if question.to_string().len() > ASKED_MAX {
                return Err(Refused::QuestionTooLong);
            }
        }
    }
    Ok(JourneyVisitVm {
        title: title(&visit.title),
        ..visit
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn visit(id: &str, at_ms: i64) -> JourneyHistoryChangeVm {
        JourneyHistoryChangeVm::Visit {
            visit: JourneyVisitVm {
                what: JourneyVisitedVm::Place { id: id.to_owned() },
                title: id.to_owned(),
                at_ms,
            },
        }
    }

    fn went(changes: impl IntoIterator<Item = JourneyHistoryChangeVm>) -> JourneyHistoryVm {
        let mut kept = JourneyHistoryVm::default();
        for change in changes {
            kept.apply(change).expect("kept");
        }
        kept
    }

    #[test]
    fn the_wire_shapes_are_the_maps() {
        let text = json!({ "off": false, "visits": [
            { "what": { "kind": "node", "link": "keeper://d/a/node/n", "folder": true }, "title": "Plan", "atMs": 3 },
            { "what": { "kind": "search", "question": { "text": "harbor" } }, "title": "harbor", "atMs": 2 },
            { "what": { "kind": "place", "id": "messages" }, "title": "Messages", "atMs": 1 },
        ] });
        let kept = JourneyHistoryVm::read(Some(&text.to_string()));
        assert_eq!(kept.visits.len(), 3);
        assert_eq!(serde_json::to_value(&kept).expect("json"), text);
        for change in [
            json!({ "kind": "visit", "visit": text["visits"][0] }),
            json!({ "kind": "remove", "atMs": 3 }),
            json!({ "kind": "empty" }),
            json!({ "kind": "turn", "off": true }),
        ] {
            let read: JourneyHistoryChangeVm =
                serde_json::from_value(change.clone()).expect("a change");
            assert_eq!(serde_json::to_value(&read).expect("json"), change);
        }
        for damaged in [None, Some(""), Some("[]"), Some("{\"visits\":7}")] {
            assert_eq!(JourneyHistoryVm::read(damaged), JourneyHistoryVm::default());
        }
    }

    #[test]
    fn the_newest_stands_first_and_the_same_twice_is_one() {
        let kept = went([visit("a", 1), visit("b", 2), visit("b", 3), visit("a", 4)]);
        let seen: Vec<(&str, i64)> = kept
            .visits
            .iter()
            .map(|visit| (visit.title.as_str(), visit.at_ms))
            .collect();
        assert_eq!(seen, [("a", 4), ("b", 3), ("a", 1)]);
    }

    #[test]
    fn it_is_bounded() {
        let many = i64::try_from(VISITS_MAX).expect("small") + 1;
        let mut kept = went((0..many).map(|n| visit(&format!("p{n}"), n)));
        assert_eq!(kept.visits.len(), VISITS_MAX);
        assert_eq!(kept.visits.last().map(|visit| visit.at_ms), Some(1));
        let before = kept.clone();
        let asked = |text: String| JourneyHistoryChangeVm::Visit {
            visit: JourneyVisitVm {
                what: JourneyVisitedVm::Search {
                    question: json!({ "text": text }),
                },
                title: "x".repeat(300),
                at_ms: many,
            },
        };
        assert_eq!(
            kept.apply(asked("x".repeat(ASKED_MAX))),
            Err(Refused::QuestionTooLong)
        );
        assert_eq!(kept.apply(visit("", 9)), Err(Refused::BadReference));
        assert_eq!(kept, before, "a refused change moves nothing");
        kept.apply(asked("harbor".to_owned())).expect("kept");
        assert_eq!(kept.visits[0].title.len(), 200);
    }

    #[test]
    fn the_person_takes_one_out_empties_it_and_turns_it_off() {
        let mut kept = went([visit("a", 1), visit("b", 2), visit("c", 3)]);
        kept.apply(JourneyHistoryChangeVm::Remove { at_ms: 2 })
            .expect("removed");
        assert_eq!(kept.visits.len(), 2);
        kept.apply(JourneyHistoryChangeVm::Empty).expect("emptied");
        assert!(kept.visits.is_empty());
        kept.apply(visit("a", 4)).expect("kept");
        kept.apply(JourneyHistoryChangeVm::Turn { off: true })
            .expect("off");
        kept.apply(visit("b", 5)).expect("nothing is written");
        assert!(kept.off && kept.visits.is_empty());
        kept.apply(JourneyHistoryChangeVm::Turn { off: false })
            .expect("on");
        kept.apply(visit("b", 6)).expect("kept");
        assert_eq!(kept.visits.len(), 1);
    }
}
