//! What the calendar asks of a drive's graph (D-69): the ties of its events, read from
//! this device's rows and its waiting edits, and the person's hand that makes them and
//! takes them away. Every change goes through the graph module, so it is kept offline,
//! sent once, and has a way back as any edit has.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;

use chrono::NaiveDate;
use keeper_calendar::journal::Note;
use keeper_calendar::ties::{EventNode, Made, Tie, To};
use keeper_calendar_api::{CalendarTiedKind, MODULE};
use keeper_graph::ui::{ties, UNCHANGED};
use keeper_graph_api::GraphEditAnswerVm;
use keeper_ports::LinkState;
use keeper_runtime_api::{Decide, OpError};
use serde_json::{json, Value};

use super::{journal, Held, AWAY};

/// What a relation the rule by time made is called after.
const RULE: &str = "by time";
/// Said of what lies in another drive of the domain than the calendars do.
const ELSEWHERE: &str = "It is in another drive than this event, so the two are not tied.";
const ALREADY: &str = "The two are tied already.";

/// Run `asked` to its end: these calls are made where blocking hurts nobody.
fn waited<T>(asked: impl Future<Output = T>) -> T {
    tokio::runtime::Handle::current().block_on(asked)
}

impl Held {
    pub(super) fn target(&self) -> keeper_graph_api::Target {
        keeper_graph_api::Target {
            server: self.server.clone(),
            domain: self.source.database.clone(),
        }
    }

    /// Those of `entries` that are folders of a recording.
    fn recordings_among(&self, entries: &BTreeSet<&str>) -> BTreeSet<String> {
        let rows = self.source.replica.query(
            "SELECT DISTINCT parent_id AS folder FROM files_entries \
             WHERE domain = ?1 AND parent_id IN (SELECT value FROM json_each(?2)) \
             AND name IN ('manifest.json', 'recording.json') AND lifecycle = 'live'",
            &[
                json!(self.source.database),
                json!(json!(entries).to_string()),
            ],
        );
        rows.unwrap_or_default()
            .iter()
            .filter_map(|row| Some(row.get("folder")?.as_str()?.to_owned()))
            .collect()
    }

    fn told(&self, ties: Vec<ties::Tied>) -> Vec<Tie> {
        let entries = ties.iter().filter_map(|tie| tie.entry.as_deref()).collect();
        let recordings = self.recordings_among(&entries);
        ties.into_iter()
            .map(|tie| Tie {
                kind: match &tie.entry {
                    Some(entry) if recordings.contains(entry) => CalendarTiedKind::Recording,
                    _ if tie.status.is_some() => CalendarTiedKind::Task,
                    Some(_) if tie.kind == "Resource" => CalendarTiedKind::Page,
                    _ => CalendarTiedKind::Other,
                },
                edge: tie.edge,
                event: tie.stand,
                event_title: tie.stand_title,
                node: tie.node,
                title: tie.title,
                entry: tie.entry,
                by_time: tie.rule.is_some(),
                active: tie.active,
                waiting: tie.waiting,
            })
            .collect()
    }

    pub(super) fn ties_of_events(&self, events: &[String]) -> Result<Vec<Tie>, String> {
        let ties = self.graph.over(&self.target(), |graph, overlay| {
            ties::of_stands(graph, overlay, events)
        })?;
        Ok(self.told(ties))
    }

    pub(super) fn events_of_entries(
        &self,
        entries: &[String],
    ) -> Result<BTreeMap<String, Vec<Tie>>, String> {
        let ties = self.graph.over(&self.target(), |graph, overlay| {
            ties::of_entries(graph, overlay, MODULE, entries)
        })?;
        Ok(ties
            .into_iter()
            .map(|(entry, ties)| (entry, self.told(ties)))
            .collect())
    }

    /// The other ties of the two that `edge` ties: a person on one device and the rule on
    /// another may both have made one.
    fn beside(&self, edge: &str) -> Vec<String> {
        let rows = self.source.replica.query(
            "SELECT o.id AS id FROM kg_edges e JOIN kg_edges o ON o.graph = e.graph \
             AND o.from_id = e.from_id AND o.to_id = e.to_id AND o.type = e.type \
             AND o.id <> e.id AND o.lifecycle = 'active' \
             WHERE e.graph = ?1 AND e.id = ?2 AND e.type = ?3",
            &[
                json!(self.source.database),
                json!(edge),
                json!(ties::LINKS_TO),
            ],
        );
        rows.unwrap_or_default()
            .iter()
            .filter_map(|row| Some(row.get("id")?.as_str()?.to_owned()))
            .collect()
    }

    /// Whether `to` is a file, or a node of one, in another drive of this domain than the
    /// calendars are in.
    fn is_elsewhere(&self, to: &To) -> Result<bool, String> {
        let (To::Entry(id) | To::Node(id)) = to;
        let sql = match to {
            To::Entry(_) => "SELECT drive_key FROM files_entries WHERE domain = ?1 AND id = ?2",
            To::Node(_) => {
                "SELECT f.drive_key AS drive_key FROM kg_file_refs r \
                 JOIN files_entries f ON f.id = r.entry_id \
                 WHERE r.graph = ?1 AND r.node_id = ?2"
            }
        };
        let rows = self
            .source
            .replica
            .query(sql, &[json!(self.source.database), json!(id)])
            .map_err(|error| error.to_string())?;
        let Some(key) = rows
            .first()
            .and_then(|row| row.get("drive_key"))
            .and_then(Value::as_str)
        else {
            return Ok(false);
        };
        let files = self.here()?;
        let drive = self.drive(&files)?;
        Ok(drive.is_none_or(|drive| key != self.key_of(&drive)))
    }
}

/// The person's hand on one domain.
pub(super) struct Hand<'a> {
    pub(super) held: &'a Held,
    pub(super) by: &'a Decide,
}

/// What `answer` says, and whether it is done or kept.
fn said(answer: Result<GraphEditAnswerVm, OpError>) -> (bool, String) {
    match answer {
        Ok(answer) if answer.sentence == UNCHANGED => (true, ALREADY.to_owned()),
        Ok(answer) => (answer.ok, answer.sentence),
        Err(error) => (false, error.detail),
    }
}

impl keeper_calendar::Hand for Hand<'_> {
    fn tie(&self, event: &EventNode, to: &To, by_time: bool) -> Made {
        match self.held.is_elsewhere(to) {
            Ok(false) => {}
            Ok(true) => return Made::Never(ELSEWHERE.to_owned()),
            Err(sentence) => return Made::Later(sentence),
        }
        let tie = ties::Tie {
            stand: ties::Stand {
                id: event.id.clone(),
                title: event.title.clone(),
                url: event.url.clone(),
                date: event.start.clone(),
                module: MODULE.to_owned(),
            },
            to: match to {
                To::Entry(entry) => ties::To::Entry(entry.clone()),
                To::Node(node) => ties::To::Node(node.clone()),
            },
            rule: by_time.then(|| RULE.to_owned()),
        };
        let target = self.held.target();
        let answer = waited(self.held.graph.tie(self.by, &target, tie));
        // Whom the server refuses, as one who may only read, it refuses again.
        let by_server = matches!(&answer, Ok((_, true)));
        match said(answer.map(|(answer, _)| answer)) {
            (true, sentence) => Made::Tied(sentence),
            (false, sentence) if by_server || sentence == ties::TAKEN_AWAY => Made::Never(sentence),
            (false, sentence) => Made::Later(sentence),
        }
    }

    fn untie(&self, edge: &str) -> (bool, String) {
        let target = self.held.target();
        let untie = |edge: &str| {
            let asked = self.held.graph.untie(self.by, &target, edge.to_owned());
            said(waited(asked))
        };
        let same = self.held.beside(edge);
        let done = untie(edge);
        if done.0 {
            for other in same {
                let (ok, sentence) = untie(&other);
                if !ok {
                    tracing::info!(%sentence, "the rule's own tie of the two stays");
                }
            }
        }
        done
    }

    fn write_day(&self, day: NaiveDate) -> Result<Note, String> {
        let held = self.held;
        if held.source.replica.state().link != LinkState::Connected
            || super::was_left(&held.hq, &held.source)
        {
            return Err(AWAY.to_owned());
        }
        let files = held.shell.open_files(&held.hq, &held.source.database)?;
        let drive = held.drive(&files)?.ok_or(journal::NO_NOTES)?;
        let beside = held.state()?.with_extension("days");
        let written = journal::write(&held.source, &files, &drive, day, &beside)?;
        held.source.replica.sync_now();
        let node = written.entry.and_then(|(entry, text)| {
            let target = held.target();
            let answer = waited(held.graph.place(self.by, &target, &entry, text))
                .inspect_err(|error| tracing::info!(%error, "a day's page is not on the map yet"));
            answer.ok()?.created_node
        });
        Ok(Note {
            node,
            title: day.to_string(),
            date: Some(day.to_string()),
            path: Some(written.path),
        })
    }
}
