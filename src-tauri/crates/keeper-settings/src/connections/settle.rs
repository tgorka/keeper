//! A conflict and what a person chooses of it (D-95): which text may be kept,
//! where a choice that was made stands, and why one settled nothing. The choice
//! is an `asked` run that names the file in `resolve`; keeper writes neither
//! text, so until that run ended all that is so is that it was sent.

use keeper_jobs_api::model::JobState;
use keeper_settings_api::connections::{Direction, Document, Keep};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::places::ConnectionOutsideVm;
use super::runs::{field, own, ConnectionLastVm, ConnectionOpenState, ConnectionOpenVm, Run};
use super::{ask_refusal, Ask, ConnectionFindVm, RunsOf};

/// What a person chooses of a conflict, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionSettleVm {
    /// The revision the file here has: what its text is compared by.
    pub revision: Option<String>,
    /// The text from outside beside it; `null` where none is on this device.
    pub outside: Option<ConnectionOutsideVm>,
    /// Which texts may be kept now: none while a choice is on its way, and none
    /// where no runner acts on one.
    #[ts(type = "(\"here\" | \"outside\")[]")]
    pub keeps: Vec<Keep>,
    /// The choice that was made and has not come to its end.
    pub chosen: Option<ConnectionChosenVm>,
    /// Why the last choice settled nothing, in a sentence.
    pub again: Option<String>,
}

/// A choice a person made, until its run ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionChosenVm {
    #[ts(type = "\"here\" | \"outside\"")]
    pub keep: Keep,
    /// Where the run that carries it is.
    pub state: ConnectionOpenState,
    /// The machine it was sent to.
    pub runner: String,
    #[ts(type = "number")]
    pub since_ms: u64,
}

/// Whether the runs of `document` act on a choice where no text from outside
/// stands beside the file: Google's do for files, and for contacts whose edits go
/// back. They never do for a calendar.
fn acts_alone(document: &Document) -> bool {
    let chosen = |what: &str| document.include.iter().any(|one| one.starts_with(what));
    document.provider.goes_both_ways()
        && !chosen("calendar:")
        && (document.direction == Direction::Both || !chosen("contacts"))
}

impl RunsOf<'_> {
    /// What there is to choose of `conflict`, which `telling` found.
    pub(super) fn settle(&self, conflict: &ConnectionFindVm, telling: &Run) -> ConnectionSettleVm {
        let entry_id = conflict.entry_id.as_deref();
        let outside = entry_id.and_then(|id| self.places.outside(id));
        let chosen = entry_id.and_then(|id| self.chosen(id));
        let keeps = match (&chosen, &conflict.file) {
            (None, Some(_)) => self.keeps(conflict.kind.as_deref(), outside.is_some()),
            _ => Vec::new(),
        };
        let again = entry_id
            .filter(|_| chosen.is_none())
            .and_then(|id| self.again(id, &conflict.path, telling));
        ConnectionSettleVm {
            revision: entry_id.and_then(|id| self.places.revision(id)),
            outside,
            keeps,
            chosen,
            again,
        }
    }

    /// Which texts a runner takes a choice of.
    fn keeps(&self, kind: Option<&str>, is_beside: bool) -> Vec<Keep> {
        match (kind, self.document) {
            (_, None) => Vec::new(),
            _ if is_beside => vec![Keep::Here, Keep::Outside],
            (_, Some(document)) if !acts_alone(document) => Vec::new(),
            // A file that was changed here alone stays as it is without a choice.
            (Some("changed_here"), _) => vec![Keep::Outside],
            (Some("changed_both"), _) => vec![Keep::Here, Keep::Outside],
            _ => Vec::new(),
        }
    }

    /// The run that carries a person's choice for the file `entry_id`, unless it
    /// ended.
    fn chosen(&self, entry_id: &str) -> Option<ConnectionChosenVm> {
        let now = if self.current { self.now_ms } else { 0 };
        let document = self.document?;
        let sent = own(self.runs, self.name)
            .filter(|run| run.is_open_for(document, now))
            .filter_map(|run| Some((run.choice_of(entry_id)?, run)))
            .max_by_key(|(_, run)| run.job.submitted_at_ms)
            .map(|(keep, run)| {
                let open = ConnectionOpenVm::of(run, now);
                ConnectionChosenVm {
                    keep,
                    state: open.state,
                    runner: open.runner,
                    since_ms: open.since_ms,
                }
            });
        sent.or_else(|| {
            let (keep, ask) = self
                .asked(entry_id)
                .filter(|(_, ask)| ask.refused.is_none())
                .max_by_key(|(_, ask)| ask.at_ms)?;
            Some(ConnectionChosenVm {
                keep,
                state: ConnectionOpenState::Sending,
                runner: ask.runner.clone(),
                since_ms: ask.at_ms,
            })
        })
    }

    /// The runs asked for here that carry a choice for the file `entry_id`.
    fn asked<'s>(&'s self, entry_id: &'s str) -> impl Iterator<Item = (Keep, &'s Ask)> {
        let own = self.asks.iter().filter(|ask| ask.connection == self.name);
        own.filter_map(move |ask| {
            let choice = ask.choices.iter().find(|one| one.entry_id == entry_id)?;
            Some((choice.keep, ask))
        })
    }

    /// Why a choice for the file `entry_id` did not settle what `telling` found at
    /// `path`: it was that run's own, or came after it.
    fn again(&self, entry_id: &str, path: &str, telling: &Run) -> Option<String> {
        let told_ms = telling.job.ended_at_ms;
        let ended = own(self.runs, self.name)
            .filter(|run| run.choice_of(entry_id).is_some() && run.job.ended_at_ms.is_some())
            .filter(|run| run.job.id == telling.job.id || run.job.ended_at_ms > told_ms)
            .max_by_key(|run| (run.job.ended_at_ms, &run.job.id));
        let since = ended.unwrap_or(telling).job.submitted_at_ms;
        let refused = self
            .asked(entry_id)
            .filter(|(_, ask)| ask.at_ms > since)
            .filter_map(|(_, ask)| Some((ask.at_ms, ask.refused.as_ref()?)))
            .max_by_key(|(at_ms, _)| *at_ms);
        if let Some((_, (code, sentence))) = refused {
            return Some(ask_refusal(code.as_deref(), sentence));
        }
        let run = ended?;
        if run.job.state == JobState::Succeeded {
            return Some(match self.reason(run, path) {
                Some(reason) => format!("The runner left it: {reason}."),
                // A long result leaves out what it says of single files first.
                None => "The run ended and left it as it was. It asks once more where one of the \
                         texts changed after the choice."
                    .to_owned(),
            });
        }
        let target = self.document.map(|document| document.target.as_str());
        let last = ConnectionLastVm::of(run, target)?;
        let said = [last.why, last.told].into_iter().flatten();
        let said: Vec<String> = said.collect();
        Some(match said.is_empty() {
            true => "The run was cancelled before it settled this.".to_owned(),
            false => format!("The run failed. {}", said.join(" ")),
        })
    }

    /// What `run` said of the file at `path` that it did not carry.
    fn reason(&self, run: &Run, path: &str) -> Option<String> {
        let skipped = field(&run.job, "skipped").and_then(Value::as_array)?;
        let word = |one: &Value, key: &str| Some(one.get(key)?.as_str()?.trim().to_owned());
        let of = |one: &&Value| word(one, "path").as_deref() == Some(path);
        let reason = word(skipped.iter().find(of)?, "reason")?;
        let reason = reason.trim_end_matches('.').to_owned();
        (!reason.is_empty()).then_some(reason)
    }
}
