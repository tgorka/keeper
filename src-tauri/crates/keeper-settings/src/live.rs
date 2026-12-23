//! What is set for a drive, at the graph's levels (D-78): the values in force and
//! whose each is, from the documents of its domain's shared configuration, which
//! everybody in the domain holds.
//!
//! **What is not said.** Of a connection neither its account, nor where its
//! secret is kept, nor the machine that runs it. Of the organisation's list,
//! which holds where a drive has none, only what names something in this drive:
//! the rest is another domain's. A person's own settings, and those of a device,
//! are in no document of a domain and are not said at all.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use keeper_graph_api::live::{counted, LivePart, LiveReads, LiveSaid};
use keeper_ports::{LinkState, Replica, Source};
use keeper_settings_api::connections::{
    is_name, name_of, read_all, Direction, Document, Every, Provider, Refused, KEYS,
};
use serde_json::Value;

use crate::left_out::{
    in_force, is_here, lines, SearchLeaves, SearchLeftOutFrom, SearchLeftOutLineVm,
};
use crate::seed::row_text;

/// The organisation's domain as this program holds it, for the drive of the
/// domain asked about: `None` where there is none beside it, and a sentence where
/// there is one that is not here.
pub type Organisation = Arc<dyn Fn(&str) -> Result<Option<Arc<dyn Replica>>, String> + Send + Sync>;

/// What is set for the drives of `sources`, all of `server`.
#[must_use]
pub fn parts(server: &str, sources: Vec<Source>, organisation: Organisation) -> Vec<LivePart> {
    let held = Arc::new(Held {
        server: server.to_owned(),
        sources,
    });
    vec![
        LivePart {
            module: "search",
            title: "Search",
            reads: Arc::new(Search {
                held: Arc::clone(&held),
                organisation,
            }),
        },
        LivePart {
            module: "connections",
            title: "Connections",
            reads: Arc::new(Connections { held }),
        },
    ]
}

struct Held {
    server: String,
    sources: Vec<Source>,
}

impl Held {
    /// The domain, once its documents are here.
    fn source(&self, server: &str, domain: &str) -> Result<&Source, String> {
        let mut sources = self.sources.iter();
        let source = sources
            .find(|source| self.server == server && source.database == domain)
            .ok_or("this program does not follow this drive's settings")?;
        let alone = source.replica.state().link == LinkState::Local;
        if !alone && !is_here(source.replica.as_ref()) {
            return Err("this drive's settings are not on this device yet".to_owned());
        }
        Ok(source)
    }
}

struct Search {
    held: Arc<Held>,
    organisation: Organisation,
}

impl LiveReads for Search {
    fn now(&self, server: &str, domain: &str) -> Result<LiveSaid, String> {
        let source = self.held.source(server, domain)?;
        // Asked for only where the drive has no list of its own.
        let (doc, from) = match in_force(source, None)? {
            (_, SearchLeftOutFrom::Nobody) => {
                let general = (self.organisation)(domain)?;
                in_force(source, general.as_deref())?
            }
            own => own,
        };
        let lines = lines(source, &doc).map_err(|_| "this device could not count its files")?;
        Ok(searched(&lines, from, doc.max_mb()))
    }
}

fn searched(lines: &[SearchLeftOutLineVm], from: SearchLeftOutFrom, max_mb: u32) -> LiveSaid {
    let here = |line: &&SearchLeftOutLineVm| {
        from == SearchLeftOutFrom::Drive || line.files.is_some_and(|files| files > 0)
    };
    let lines: Vec<&SearchLeftOutLineVm> = lines.iter().filter(here).collect();
    let tags = lines.iter().filter(|one| one.line.starts_with("tag:"));
    let tags = tags.count();
    let folders = lines.len() - tags;
    let out: Vec<String> = [(folders, "folder"), (tags, "tag")]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| counted(count, what))
        .collect();
    let whose = match from {
        SearchLeftOutFrom::Drive => "by this drive's own list",
        SearchLeftOutFrom::General => "by the organisation's list, for this drive has none",
        SearchLeftOutFrom::Nobody => "by keeper's own rule",
    };
    let (brief, what) = match out.is_empty() {
        true => ("only temp left out".to_owned(), "temp alone".to_owned()),
        false => (
            format!("{} left out", out.join(" and ")),
            format!("temp, {}", out.join(" and ")),
        ),
    };
    let mut said = vec!["temp: never searched".to_owned()];
    said.extend(lines.iter().map(|one| {
        let left = match one.leaves {
            SearchLeaves::Nothing => "never searched",
            SearchLeaves::Name => "found by its name alone",
            SearchLeaves::Words => "found by its name and words, not by its meaning",
            SearchLeaves::All => "searched",
        };
        match one.files {
            None => format!("{}: {left}; the drive has no such folder now", one.line),
            Some(files) => format!("{}: {left} ({})", one.line, counted(files as usize, "file")),
        }
    }));
    said.push(format!("a file over {max_mb} MB: not found by its meaning"));
    LiveSaid {
        brief,
        sentence: format!("The search leaves out {what}, {whose}."),
        lines: said,
    }
}

struct Connections {
    held: Arc<Held>,
}

impl LiveReads for Connections {
    fn now(&self, server: &str, domain: &str) -> Result<LiveSaid, String> {
        let source = self.held.source(server, domain)?;
        let sql = "SELECT key, value, value_blob FROM config_values";
        let rows = source
            .replica
            .query(sql, &[])
            .map_err(|_| "this device could not read them")?;
        let texts: BTreeMap<&str, String> = rows
            .iter()
            .filter_map(|row| {
                let name = name_of(row.get("key").and_then(Value::as_str)?)?;
                // One without a text is refused like any other that says nothing.
                let text = row_text(row, |blob| source.replica.cached_blob(blob));
                Some((name, text.unwrap_or_default()))
            })
            .collect();
        let texts = texts.iter().map(|(name, text)| (*name, text.as_str()));
        Ok(connected(&read_all(texts)))
    }
}

fn connected(read: &BTreeMap<String, Result<Document, Refused>>) -> LiveSaid {
    let used: Vec<&Document> = read.values().filter_map(|one| one.as_ref().ok()).collect();
    let broken = read.len() - used.len();
    let from: BTreeSet<&str> = used.iter().map(|one| provider(one.provider)).collect();
    let from = Vec::from_iter(from).join(" and ");
    let mut brief = match used.len() {
        0 => "none".to_owned(),
        count => format!("{count} from {from}"),
    };
    let mut sentence = match used.len() {
        0 => "No connection brings files into this drive".to_owned(),
        1 => format!("1 connection brings files into this drive, from {from}"),
        count => format!("{count} connections bring files into this drive, from {from}"),
    };
    if broken > 0 {
        brief.push_str(&format!(", {broken} that cannot be used"));
        sentence.push_str(&format!(", and {broken} cannot be used"));
    }
    sentence.push('.');
    LiveSaid {
        brief,
        sentence,
        lines: read
            .iter()
            .map(|(name, one)| connection(name, one))
            .collect(),
    }
}

fn connection(name: &str, read: &Result<Document, Refused>) -> String {
    let name = if is_name(name) { name } else { "one" };
    let document = match read {
        Ok(document) => document,
        // Any other key is what somebody typed.
        Err(refused) if KEYS.contains(&refused.key.as_str()) => {
            return format!(
                "{name}: cannot be used, {}: {}",
                refused.key, refused.sentence
            )
        }
        Err(refused) => return format!("{name}: cannot be used, {}", refused.sentence),
    };
    let every = match document.every {
        Every::Quarter => "every 15 minutes",
        Every::Hour => "every hour",
        Every::Day => "once a day",
        Every::Manual => "when a person starts it",
    };
    let way = match document.direction {
        Direction::In => "one way",
        Direction::Both => "both ways",
    };
    let outside = match document.trusted {
        true => "",
        false => "; what it brings counts as outside content",
    };
    let from = provider(document.provider);
    format!(
        "{name}: {from} into {}, {every}, {way}{outside}",
        document.target
    )
}

fn provider(provider: Provider) -> &'static str {
    match provider {
        Provider::Github => "GitHub",
        Provider::Google => "Google",
        Provider::Omi => "Omi",
    }
}

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;
