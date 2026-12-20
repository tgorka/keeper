//! A session's label as keeper shows it (story 120.2, UX-DR-E120-3): the
//! server's `graph.session_sources` for the session — the graph part, which
//! keeps the web, `run` and MCP off for the session's life, and the drive
//! part, the domains whose files it read. A file carrying sources labels the
//! session that reads it, so a session can become labelled by a file read
//! alone; this says so above its conversation.
//!
//! The answer is read off the view's thread and kept for [`LABEL_FOR`].

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use keeper_files_api::agent_write::SessionSources;
use keeper_ports::Source;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// How long a session's label is shown before it is read again.
pub const LABEL_FOR: Duration = Duration::from_secs(30);

/// A session's label (UX-DR-E120-3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentSessionLabelVm {
    /// The graph part: the domains whose content the session read.
    pub sources: Vec<String>,
    /// The drive part: the domains whose drive files the session read.
    pub drives: Vec<String>,
    /// What keeper says of it.
    pub sentence: String,
}

/// The label of `answer`; `None` when the session read nothing of another
/// domain.
#[must_use]
pub fn label_of(answer: &SessionSources) -> Option<AgentSessionLabelVm> {
    let sentence = if !answer.sources.is_empty() {
        format!(
            "This conversation read content of {}: the web, run and MCP stay off for it.",
            answer.sources.join(", ")
        )
    } else if !answer.drives.is_empty() {
        format!(
            "This conversation read files of {}.",
            answer.drives.join(", ")
        )
    } else {
        return None;
    };
    Some(AgentSessionLabelVm {
        sources: answer.sources.clone(),
        drives: answer.drives.clone(),
        sentence,
    })
}

/// `graph.session_sources` for `session`, asked of its own domain.
///
/// # Errors
/// No answer: its sentence.
pub fn read(source: &Source, session: &str) -> Result<SessionSources, String> {
    let params = serde_json::json!({"version": 1, "session": session});
    let row = source
        .replica
        .remote_query("graph.session_sources", params)
        .map_err(|error| error.to_string())?
        .into_iter()
        .next()
        .ok_or_else(|| "graph.session_sources answered nothing".to_owned())?;
    serde_json::from_value(serde_json::Value::Object(row)).map_err(|error| error.to_string())
}

/// The database and the session.
pub type Key = (String, String);

/// The labels last read, by session.
#[derive(Default)]
pub struct Labels {
    seen: Mutex<HashMap<Key, (Instant, Option<AgentSessionLabelVm>)>>,
    busy: Mutex<HashSet<Key>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Labels {
    /// The label last read for `key`, and whether to read it again.
    pub fn shown(&self, key: &Key) -> (Option<AgentSessionLabelVm>, bool) {
        match lock(&self.seen).get(key) {
            Some((at, label)) => (label.clone(), at.elapsed() >= LABEL_FOR),
            None => (None, true),
        }
    }

    /// Take `key` to read it, unless a read of it runs.
    pub fn take(&self, key: &Key) -> bool {
        lock(&self.busy).insert(key.clone())
    }

    /// Keep what was read for `key` (an unanswered read keeps the label last
    /// shown) and let it go.
    pub fn keep(&self, key: &Key, answer: Result<SessionSources, String>) {
        let mut seen = lock(&self.seen);
        let label = match answer {
            Ok(answer) => label_of(&answer),
            Err(error) => {
                tracing::debug!(%error, "graph.session_sources was not answered");
                seen.get(key).and_then(|(_, label)| label.clone())
            }
        };
        seen.insert(key.clone(), (Instant::now(), label));
        drop(seen);
        lock(&self.busy).remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(sources: &[&str], drives: &[&str]) -> SessionSources {
        SessionSources {
            session: "s1".to_owned(),
            sources: sources.iter().map(|s| (*s).to_owned()).collect(),
            drives: drives.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    /// 120.2-AC17: a session that read a file carrying B's content shows B,
    /// and that the web, run and MCP are off; one that read only another
    /// domain's files says which; one that read neither shows no label.
    #[test]
    fn a_session_labelled_by_a_file_read_says_so() {
        let label = label_of(&answer(&["beta"], &["beta"])).expect("labelled");
        assert_eq!(label.sources, ["beta"]);
        assert!(label.sentence.contains("beta"), "{}", label.sentence);
        assert!(label.sentence.contains("the web, run and MCP stay off"));
        let drives = label_of(&answer(&[], &["gamma"])).expect("a drive part");
        assert_eq!(drives.sentence, "This conversation read files of gamma.");
        assert_eq!(label_of(&answer(&[], &[])), None);
    }

    /// An unanswered read keeps the label last shown, so a session never
    /// looks unlabelled because the server could not be asked.
    #[test]
    fn an_unanswered_read_keeps_the_label_shown() {
        let labels = Labels::default();
        let key = ("alpha".to_owned(), "s1".to_owned());
        assert_eq!(labels.shown(&key), (None, true));
        assert!(labels.take(&key));
        assert!(!labels.take(&key), "one read at a time");
        labels.keep(&key, Ok(answer(&["beta"], &[])));
        let (shown, stale) = labels.shown(&key);
        assert!(!stale);
        assert!(labels.take(&key));
        labels.keep(&key, Err("offline".to_owned()));
        assert_eq!(labels.shown(&key).0, shown);
        assert!(shown.is_some());
    }
}
