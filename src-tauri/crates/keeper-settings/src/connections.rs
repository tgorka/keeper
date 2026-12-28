//! A drive's connections as a person sees and changes them (D-88): [`read`]
//! joins the documents `connections/<name>.toml` with the runs, which are jobs
//! of the same domain, into one view model, and [`change`] writes a document as
//! that person.
//!
//! Every word of a document is judged by the contract
//! ([`keeper_settings_api::connections`]), and so is when a run is due and since
//! when it is late: the window draws the answer and reads no clock. A document
//! this keeper cannot read, of a newer one or of nobody, is shown as it stands
//! and never written over. What waits for the link and what the server refused
//! is as for every document this device publishes ([`crate::publish`]).
//!
//! **Whose it is to change.** Only an owner of the drive writes these, and no
//! device is told who that is: the server judges a write. Once it refused one of
//! this person's for that, the list is read-only, and the next one that is taken
//! opens it again.

mod origin;
mod places;
mod runs;
mod settle;

use std::collections::{BTreeMap, BTreeSet};

use keeper_ports::{Source, CONFLICT};
use keeper_settings_api::connections::{
    self as contract, Choice, Direction, Document, Every, Provider, Refused,
};
use keeper_settings_api::write::DomainKind;
use keeper_settings_api::Refusal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use toml::Value as Word;
use ts_rs::TS;

pub use origin::{origin, ConnectionOriginVm};
pub use places::{ConnectionFileVm, ConnectionOutsideVm};
pub use runs::{
    runs_of, ConnectionCountsVm, ConnectionEnd, ConnectionLastVm, ConnectionOpenState,
    ConnectionOpenVm, Run,
};
pub use settle::{ConnectionChosenVm, ConnectionSettleVm};

use crate::publish::{
    connected, held, refusal, save, text_of, waiting_connections, NotPublished, Target, TABLE,
};
use crate::SettingsError;
use places::Places;
use runs::{count, field, last_run, open_run, telling_run};

/// Every drive's connections, as the window draws them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionsVm {
    /// The person's own drive first and the general one last.
    pub drives: Vec<DriveConnectionsVm>,
    /// The shapes of a credential, as patterns: a text one of them fits is
    /// refused in the window, before it is sent.
    pub shapes: Vec<String>,
}

impl ConnectionsVm {
    #[must_use]
    pub fn of(drives: Vec<DriveConnectionsVm>) -> Self {
        Self {
            drives,
            shapes: contract::shapes().map(str::to_owned).collect(),
        }
    }
}

/// What one drive follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DriveConnectionsVm {
    pub domain: String,
    pub display_name: String,
    /// By name.
    pub connections: Vec<ConnectionVm>,
    /// Why nothing can be changed here, in a sentence; `null` when it can.
    pub fixed: Option<String>,
    /// `fixed` is what the server said of this person once: they may try again.
    pub again: bool,
    /// What became of a change whose connection is not listed.
    pub said: Option<String>,
    /// This device hears the drive now. Otherwise its runs are as they were last
    /// heard of, and nothing is called late.
    pub current: bool,
}

/// One connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionVm {
    pub name: String,
    /// What it says, everything left out filled in; `null` where this keeper
    /// cannot read it.
    pub document: Option<ConnectionDocumentVm>,
    pub unread: Option<ConnectionUnreadVm>,
    /// The drive has no folder it could write into.
    pub target_missing: bool,
    /// What became of the last change made here.
    pub said: Option<String>,
    /// `null` while the drive's runs are not on this device.
    pub runs: Option<ConnectionRunsVm>,
}

/// A connection's document, as the form shows and writes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct ConnectionDocumentVm {
    #[ts(type = "\"github\" | \"google\" | \"omi\"")]
    pub provider: Provider,
    pub account: String,
    pub secret: Option<String>,
    pub include: Vec<String>,
    pub branch: Option<String>,
    #[ts(type = "\"in\" | \"both\"")]
    pub direction: Direction,
    #[ts(type = "\"15m\" | \"1h\" | \"1d\" | \"manual\"")]
    pub every: Every,
    pub runner: String,
    pub target: String,
    pub keep_days: Option<u32>,
    pub trusted: bool,
}

impl From<&Document> for ConnectionDocumentVm {
    fn from(document: &Document) -> Self {
        Self {
            provider: document.provider,
            account: document.account.clone(),
            secret: document.secret.clone(),
            include: document.include.clone(),
            branch: document.branch.clone(),
            direction: document.direction,
            every: document.every,
            runner: document.runner.clone(),
            target: document.target.clone(),
            keep_days: document.keep_days,
            trusted: document.trusted,
        }
    }
}

impl ConnectionDocumentVm {
    /// The whole document, its keys in the contract's order.
    fn render(&self) -> String {
        let word = |value: &Value| value.as_str().map(|word| Word::from(word.to_owned()));
        let list = self.include.iter().cloned().map(Word::from).collect();
        let lines = [
            ("version", Some(Word::from(1))),
            ("provider", word(&json!(self.provider))),
            ("account", Some(Word::from(self.account.clone()))),
            ("secret", self.secret.clone().map(Word::from)),
            ("include", Some(Word::Array(list))),
            ("branch", self.branch.clone().map(Word::from)),
            ("direction", word(&json!(self.direction))),
            ("every", word(&json!(self.every))),
            ("runner", Some(Word::from(self.runner.clone()))),
            ("target", Some(Word::from(self.target.clone()))),
            (
                "keep_days",
                self.keep_days.map(|days| Word::from(i64::from(days))),
            ),
            ("trusted", Some(Word::from(self.trusted))),
        ];
        lines
            .into_iter()
            .filter_map(|(key, value)| Some(format!("{key} = {}\n", value?)))
            .collect()
    }
}

/// A document this keeper cannot read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionUnreadVm {
    /// What is wrong, with the key it is at.
    pub sentence: String,
    /// The text as it stands; `null` where it looks like it holds a secret, or
    /// is not on this device.
    pub text: Option<String>,
}

/// What is known of a connection's runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionRunsVm {
    pub open: Option<ConnectionOpenVm>,
    pub last: Option<ConnectionLastVm>,
    /// What stands for `last` where there is none that is known.
    pub no_run: Option<String>,
    pub found: Option<ConnectionFoundVm>,
    /// When the next run is due, or since when one is; `null` while one is under
    /// way, and where only a person starts one.
    #[ts(type = "number | null")]
    pub due_ms: Option<u64>,
    /// It is due now.
    pub due: bool,
    /// Since when its runner is late.
    #[ts(type = "number | null")]
    pub late_since_ms: Option<u64>,
    /// Why nobody can ask for a run now.
    pub ask_off: Option<String>,
    /// Why the server did not take the run somebody asked for here last.
    pub ask_refused: Option<String>,
}

/// What the last run that ended well found and did not settle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionFoundVm {
    #[ts(type = "number")]
    pub ended_ms: u64,
    /// Files changed here that the run left as they are.
    pub conflicts: Vec<ConnectionFindVm>,
    /// What the run could not carry.
    pub skipped: Vec<ConnectionFindVm>,
    /// Gone at the source and kept here.
    pub offered: Vec<ConnectionFindVm>,
    /// How many more there were than a run's result has room for.
    pub more: u32,
}

/// One thing a run told of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionFindVm {
    /// Its path below the connection's folder, as the run said it.
    pub path: String,
    /// The contract's word for a conflict; `null` for anything else.
    pub kind: Option<String>,
    /// In words, what is with it.
    pub why: Option<String>,
    pub entry_id: Option<String>,
    /// Where it lies now; `null` where this device does not have it.
    pub file: Option<ConnectionFileVm>,
    /// What a person may choose of a conflict and what became of it; `null` for
    /// anything else.
    pub settle: Option<ConnectionSettleVm>,
}

/// One change of a drive's connections.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(export)]
pub enum ConnectionChange {
    /// A new one, under a name none has.
    Add {
        name: String,
        document: ConnectionDocumentVm,
    },
    /// `document` in place of `was`, which the form began with.
    Replace {
        name: String,
        was: ConnectionDocumentVm,
        document: ConnectionDocumentVm,
    },
    /// Its document goes; what it brought stays in the drive.
    Remove { name: String },
}

impl ConnectionChange {
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Add { name, .. } | Self::Replace { name, .. } | Self::Remove { name } => name,
        }
    }
}

/// Why a change was not made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionRefusedVm {
    /// The document's key that is at fault, or `name`; `null` for the whole.
    pub key: Option<String>,
    pub sentence: String,
}

impl ConnectionRefusedVm {
    #[must_use]
    pub fn of(sentence: &str) -> Self {
        Self {
            key: None,
            sentence: sentence.to_owned(),
        }
    }

    fn at(key: &str, sentence: &str) -> Self {
        Self {
            key: Some(key.to_owned()),
            ..Self::of(sentence)
        }
    }
}

/// A run asked for on this device whose job is not among the rows yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub connection: String,
    pub runner: String,
    pub at_ms: u64,
    /// What it is to do about the conflicts of the run before.
    pub choices: Vec<Choice>,
    /// The code and the sentence the server refused it with.
    pub refused: Option<(Option<String>, String)>,
}

/// What this device knows of a domain's runs.
#[derive(Debug, Clone, Copy, Default)]
pub struct Known<'a> {
    /// The runs that are here; `None` while nobody can say which are missing.
    pub runs: Option<&'a [Run]>,
    /// `runs` are each that is open and every one that ended since this time;
    /// `None`: some of those may be missing.
    pub since_ms: Option<u64>,
    pub asks: &'a [Ask],
}

/// The params of a run a person asks for, with what they chose for the conflict
/// of one file.
#[must_use]
pub fn asked_params(connection: &str, runner: &str, choice: Option<&Choice>) -> Map<String, Value> {
    let mut params = Map::from_iter([
        ("connection".to_owned(), json!(connection)),
        ("runner".to_owned(), json!(runner)),
        ("reason".to_owned(), json!("asked")),
    ]);
    if let Some(choice) = choice {
        params.insert(contract::RESOLVE.to_owned(), json!([choice]));
    }
    params
}

/// Why the server did not take a run, by its code.
#[must_use]
pub fn ask_refusal(code: Option<&str>, sentence: &str) -> String {
    let code = code.map(|code| code.strip_prefix("hq.job.").unwrap_or(code));
    match code {
        Some("forbidden") => "Only an editor of this drive can start a run.".to_owned(),
        Some("node_placement_off" | "unknown_kind") => {
            "The server does not run this drive's connections yet. Its operator switches that on."
                .to_owned()
        }
        _ => format!("The server did not take it: {sentence}"),
    }
}

/// A connection's text as a person sees it: what waits to be sent, else the row.
struct Shown {
    /// `None` where it is not on this device.
    text: Option<String>,
    written_ms: Option<u64>,
    /// Nothing stood under this name before.
    is_first: bool,
}

/// Every connection of `target`'s drive.
fn shown(target: &Target<'_>) -> Result<BTreeMap<String, Shown>, SettingsError> {
    let rows = target.source.replica.query(
        "SELECT key, value, value_blob, revision, updated_at_ms FROM config_values \
         WHERE key LIKE 'connections/%'",
        &[],
    )?;
    let mut all: BTreeMap<String, Shown> = rows
        .iter()
        .filter_map(|row| {
            let name = contract::name_of(row.get("key")?.as_str()?)?;
            let shown = Shown {
                text: text_of(target.source, row),
                written_ms: row.get("updated_at_ms").and_then(Value::as_u64),
                is_first: row.get("revision").and_then(Value::as_u64) == Some(1),
            };
            Some((name.to_owned(), shown))
        })
        .collect();
    for key in waiting_connections(target.waiting)? {
        let (Some(name), Some(waiting)) = (contract::name_of(&key), held(target.waiting, &key)?)
        else {
            continue;
        };
        // One that is to go stands until the server took it away.
        if !waiting.text.is_empty() {
            let shown = Shown {
                text: Some(waiting.text),
                written_ms: None,
                is_first: !all.contains_key(name),
            };
            all.insert(name.to_owned(), shown);
        }
    }
    Ok(all)
}

/// The documents that read, or why one does not.
fn judged(shown: &BTreeMap<String, Shown>) -> BTreeMap<String, Result<Document, Refused>> {
    contract::read_all(
        shown
            .iter()
            .filter_map(|(name, one)| Some((name.as_str(), one.text.as_deref()?))),
    )
}

/// What `target`, which a person calls `display_name`, follows, and when that
/// changes with no row that says so; `None`: never.
///
/// # Errors
///
/// This device's own copy does not read.
pub fn read(
    target: &Target<'_>,
    display_name: &str,
    known: Known<'_>,
    now_ms: u64,
) -> Result<(DriveConnectionsVm, Option<u64>), SettingsError> {
    let source = target.source;
    let shown = shown(target)?;
    let mut documents = judged(&shown);
    let refused = refused(source)?;
    let places = Places::of(source);
    let current = connected(source);
    let mut turn = None;
    let mut connections = Vec::new();
    for (name, one) in &shown {
        let judged = documents.remove(name);
        let document = judged.as_ref().and_then(|judged| judged.as_ref().ok());
        // What was asked for here is known, also while nothing else is.
        let asked = known.asks.iter().any(|ask| ask.connection == *name);
        let runs = known.runs.or(asked.then_some(&[])).map(|runs| {
            let (vm, next) = RunsOf {
                name,
                document,
                runs,
                known: known.runs.is_some(),
                since_ms: known.since_ms,
                asks: known.asks,
                written: one,
                current,
                places: &places,
                now_ms,
            }
            .read();
            turn = turn.into_iter().chain(next).min();
            vm
        });
        connections.push(ConnectionVm {
            name: name.clone(),
            document: document.map(Into::into),
            unread: match &judged {
                Some(Ok(_)) => None,
                Some(Err(why)) => Some(ConnectionUnreadVm {
                    sentence: match why.key.as_str() {
                        "provider" => "This keeper does not know this kind of source.".to_owned(),
                        key => format!("{key}: {}.", why.sentence),
                    },
                    text: one.text.clone().filter(|text| contract::may_show(text)),
                }),
                None => Some(ConnectionUnreadVm {
                    sentence: "Its text is not on this device.".to_owned(),
                    text: None,
                }),
            },
            target_missing: document.is_some_and(|document| places.is_missing(&document.target)),
            said: became(target, name)?.map(|(said, _)| said),
            runs,
        });
    }
    let (fixed, again) = match fixed(target) {
        Some(fixed) => (Some(fixed), false),
        None if refused.iter().any(|write| write.is_not_owner()) => {
            (Some(NOT_OWNER.to_owned()), true)
        }
        None => (None, false),
    };
    let said = refused
        .iter()
        .filter(|write| !write.is_not_owner() && !shown.contains_key(&write.name))
        .map(|write| format!("{}: {}", write.name, sentence(&write.why())))
        .next();
    let vm = DriveConnectionsVm {
        domain: source.database.clone(),
        display_name: display_name.to_owned(),
        connections,
        fixed,
        again,
        said,
        current,
    };
    Ok((vm, turn))
}

/// One connection's runs, to be read.
struct RunsOf<'a> {
    name: &'a str,
    document: Option<&'a Document>,
    runs: &'a [Run],
    /// `runs` are more than nothing because nobody knows.
    known: bool,
    since_ms: Option<u64>,
    asks: &'a [Ask],
    written: &'a Shown,
    current: bool,
    places: &'a Places<'a>,
    now_ms: u64,
}

impl RunsOf<'_> {
    /// The runs, and when what is said of them changes by itself.
    fn read(&self) -> (ConnectionRunsVm, Option<u64>) {
        // Out of reach the clock says nothing of a runner: a claim is as it was
        // last heard of, nothing is due since then, and nobody is late.
        let now = if self.current { self.now_ms } else { 0 };
        let last = last_run(self.runs, self.name);
        let standing = self
            .document
            .and_then(|document| open_run(self.runs, self.name, document, now));
        let asks = || self.asks.iter().filter(|ask| ask.connection == self.name);
        let open = standing
            .map(|run| ConnectionOpenVm::of(run, now))
            .or_else(|| {
                let sending = asks().filter(|ask| ask.refused.is_none()).max_by_key(at)?;
                Some(ConnectionOpenVm {
                    state: ConnectionOpenState::Sending,
                    asked: true,
                    runner: sending.runner.clone(),
                    since_ms: sending.at_ms,
                })
            });
        // A refusal is over once any run came after it.
        let ask_refused = asks()
            .filter(|ask| open.is_none() && ask.refused.is_some())
            .max_by_key(at)
            .filter(|ask| last.is_none_or(|run| run.job.submitted_at_ms < ask.at_ms))
            .and_then(|ask| ask.refused.as_ref())
            .map(|(code, sentence)| ask_refusal(code.as_deref(), sentence));
        let sending = open
            .as_ref()
            .is_some_and(|open| open.state == ConnectionOpenState::Sending);
        let mut turns: Vec<u64> = standing.and_then(Run::held_until_ms).into_iter().collect();
        let (mut due_ms, mut late_since_ms) = (None, None);
        if let Some(document) = self.document.filter(|_| self.known && !sending) {
            let every = document.every;
            let state = runs_of(self.runs, self.name, document, now);
            // A run that ended before the rows here begin is not among them, so a
            // document older than they are says only that it is due since then.
            let written = match (self.written.written_ms, self.since_ms) {
                (Some(written), Some(since)) => Some(written.max(since)),
                _ => None,
            };
            // 0 stands for a time nobody can tell.
            due_ms = contract::due_ms(every, &state, written).filter(|due| *due > 0);
            if self.current {
                late_since_ms = contract::late_since_ms(every, &state, written, now);
            }
            if let (Some(due), Some(every)) = (due_ms, every.ms()) {
                turns.extend([due, due.saturating_add(every).saturating_add(1)]);
            }
        }
        let vm = ConnectionRunsVm {
            no_run: (self.known && last.is_none()).then(|| self.no_run().to_owned()),
            last: last.and_then(|run| {
                ConnectionLastVm::of(run, self.document.map(|document| document.target.as_str()))
            }),
            found: telling_run(self.runs, self.name).and_then(|run| self.found(run)),
            due: due_ms.is_some_and(|due| due <= now),
            due_ms,
            late_since_ms,
            ask_off: ask_off(self.document, open.as_ref()),
            ask_refused,
            open,
        };
        let next = turns.into_iter().filter(|turn| self.current && *turn > now);
        (vm, next.min())
    }

    /// What is known where no run is: that there was none is said only of a
    /// document younger than the rows here.
    fn no_run(&self) -> &'static str {
        let Shown {
            written_ms,
            is_first,
            ..
        } = self.written;
        match (self.since_ms, written_ms) {
            (_, None) if *is_first => "It has not run yet.",
            (Some(since), Some(written)) if *is_first && *written >= since => "It has not run yet.",
            (Some(_), _) => "No run this month or the last.",
            (None, _) => "No run is known on this device.",
        }
    }

    fn found(&self, run: &Run) -> Option<ConnectionFoundVm> {
        let list = |key: &str| {
            let list = field(&run.job, key).and_then(Value::as_array);
            list.into_iter().flatten().filter_map(Value::as_object)
        };
        let word = |one: &Map<String, Value>, key: &str| {
            let word = one.get(key).and_then(Value::as_str)?;
            (!word.trim().is_empty()).then(|| word.to_owned())
        };
        let find = |one: &Map<String, Value>, kind: Option<String>, why: Option<String>| {
            let entry_id = word(one, "entry_id");
            Some(ConnectionFindVm {
                path: word(one, "path")?,
                file: entry_id.as_deref().and_then(|id| self.places.file(id)),
                kind,
                why,
                entry_id,
                settle: None,
            })
        };
        let found = ConnectionFoundVm {
            ended_ms: run.job.ended_at_ms?,
            conflicts: list("conflicts")
                .filter_map(|one| {
                    let kind = word(one, "kind");
                    let why = kind.as_deref().map(conflict_words);
                    let found = find(one, kind, why)?;
                    let settle = Some(self.settle(&found, run));
                    Some(ConnectionFindVm { settle, ..found })
                })
                .collect(),
            skipped: list("skipped")
                .filter_map(|one| find(one, None, word(one, "reason")))
                .collect(),
            offered: list("offered")
                .filter_map(|one| find(one, None, None))
                .collect(),
            more: count(field(&run.job, "more")),
        };
        Some(found)
    }
}

fn at(ask: &&Ask) -> u64 {
    ask.at_ms
}

/// What a conflict is, by the contract's word.
fn conflict_words(kind: &str) -> String {
    match kind {
        "changed_both" => "Changed here and at the source".to_owned(),
        "changed_here" => "Changed here, so the runner leaves it".to_owned(),
        "removed_here" => "Taken away here, and still at the source".to_owned(),
        other => other.replace('_', " "),
    }
}

/// Why nobody can ask for a run of `document` now.
fn ask_off(document: Option<&Document>, open: Option<&ConnectionOpenVm>) -> Option<String> {
    if document.is_none() {
        return Some("This keeper cannot read this connection.".to_owned());
    }
    let open = open?;
    Some(match open.state {
        ConnectionOpenState::Running => "A run is under way.".to_owned(),
        ConnectionOpenState::Waiting => format!("A run waits for {} already.", open.runner),
        ConnectionOpenState::Sending => "A run was asked for already.".to_owned(),
    })
}

/// Makes `change` in `target`'s drive: why it was not made, else `None`, and the
/// document is on its way or waits for the link.
///
/// # Errors
///
/// It could not be written on this device.
pub fn change(
    target: &Target<'_>,
    change: &ConnectionChange,
    now_ms: i64,
) -> Result<Option<ConnectionRefusedVm>, SettingsError> {
    if let Some(fixed) = fixed(target) {
        return Ok(Some(ConnectionRefusedVm::of(&fixed)));
    }
    let shown = shown(target)?;
    let name = change.name();
    let no = |refused| Ok(Some(refused));
    let text =
        match change {
            ConnectionChange::Remove { .. } if !shown.contains_key(name) => return Ok(None),
            ConnectionChange::Remove { .. } => String::new(),
            ConnectionChange::Add { document, .. } => {
                if shown.contains_key(name) {
                    return no(ConnectionRefusedVm::at(
                        contract::NAME,
                        "This drive has a connection of this name already.",
                    ));
                }
                document.render()
            }
            ConnectionChange::Replace { was, document, .. } => {
                let stands = judged(&shown).remove(name);
                let stands = stands
                    .as_ref()
                    .map(|stands| stands.as_ref().map(ConnectionDocumentVm::from));
                match stands {
                    None => {
                        return no(ConnectionRefusedVm::of(
                            "This connection was taken away meanwhile.",
                        ))
                    }
                    Some(Err(_)) => return no(ConnectionRefusedVm::of(
                        "This keeper cannot read what stands there, so it does not write over it.",
                    )),
                    Some(Ok(stands)) if stands != *was => return no(ConnectionRefusedVm::of(
                        "This connection was changed elsewhere meanwhile. Close the form to see \
                         how it stands, and make your change again.",
                    )),
                    Some(Ok(_)) => {}
                }
                document.render()
            }
        };
    let key = contract::key_of(name);
    if !text.is_empty() {
        let others = shown
            .iter()
            .filter_map(|(name, one)| Some((name.as_str(), one.text.as_deref()?)));
        if let Err(why) = contract::check(name, &text, others) {
            return no(ConnectionRefusedVm::at(&why.key, &spoken(why.sentence)));
        }
    }
    if let Some(why) = refusal(target, &key, &text) {
        return no(ConnectionRefusedVm::of(sentence(&why)));
    }
    save(target, &key, &text, now_ms)?;
    Ok(None)
}

/// The contract's half sentence as a whole one.
fn spoken(half: &str) -> String {
    let mut chars = half.chars();
    let first = chars.next().map(|c| c.to_ascii_uppercase());
    format!("{}{}.", first.unwrap_or_default(), chars.as_str())
}

/// Whether the last change of `name` is on its way to the server.
#[must_use]
pub fn is_saving(target: &Target<'_>, name: &str) -> bool {
    matches!(became(target, name), Ok(Some((_, true))))
}

/// The changes of the drive's connections the server refused so far, for
/// [`refused_since`].
///
/// # Errors
///
/// This device's own copy does not read.
pub fn refused_before(target: &Target<'_>) -> Result<BTreeSet<String>, SettingsError> {
    let refused = refused(target.source)?;
    Ok(refused.into_iter().map(|write| write.commit_id).collect())
}

/// Why the server did not take the change of `name` that was made after
/// `before` was read; `None` while it may still, and where it did.
///
/// # Errors
///
/// This device's own copy does not read.
pub fn refused_since(
    target: &Target<'_>,
    name: &str,
    before: &BTreeSet<String>,
) -> Result<Option<String>, SettingsError> {
    let refused = refused(target.source)?;
    let mine = refused
        .iter()
        .find(|write| write.name == name && !before.contains(&write.commit_id));
    Ok(mine.map(|write| match write.is_not_owner() {
        true => NOT_OWNER.to_owned(),
        false => sentence(&write.why()).to_owned(),
    }))
}

/// Why nobody at this device changes `target`'s connections.
fn fixed(target: &Target<'_>) -> Option<String> {
    let why = match target.kind {
        _ if target.removed => sentence(&NotPublished::DeviceRemoved),
        DomainKind::General => sentence(&NotPublished::OperatorOnly),
        DomainKind::Personal | DomainKind::Group => return None,
    };
    Some(why.to_owned())
}

/// What became of the last change of `name` made here, and whether it is on its
/// way to the server.
fn became(target: &Target<'_>, name: &str) -> Result<Option<(String, bool)>, SettingsError> {
    let key = contract::key_of(name);
    if let Some(waiting) = held(target.waiting, &key)? {
        return Ok(Some(
            match (connected(target.source), waiting.text.is_empty()) {
                (true, _) => ("Saving…".to_owned(), true),
                (false, false) => (
                    "Waiting. It is saved when this device is online.".to_owned(),
                    false,
                ),
                (false, true) => (
                    "Waiting. It is taken away when this device is online.".to_owned(),
                    false,
                ),
            },
        ));
    }
    let writes = target.source.replica.row_writes(TABLE, &key, None)?;
    if !writes.pending.is_empty() {
        return Ok(Some(("Saving…".to_owned(), connected(target.source))));
    }
    // That this person is no owner is said once, of the whole list.
    Ok(writes
        .refused
        .first()
        .filter(|refused| refused.rejection.code != Refusal::ConfigWriterRefused.code())
        .map(|refused| (sentence(&why(&refused.rejection.code)).to_owned(), false)))
}

/// A write of a connection the server refused, its refusal still standing.
pub(crate) struct RefusedWrite {
    pub(crate) commit_id: String,
    name: String,
    code: String,
}

impl RefusedWrite {
    fn is_not_owner(&self) -> bool {
        self.code == Refusal::ConfigWriterRefused.code()
    }

    fn why(&self) -> NotPublished {
        why(&self.code)
    }
}

/// What the server refused of this device's changes of the drive's connections.
pub(crate) fn refused(source: &Source) -> Result<Vec<RefusedWrite>, SettingsError> {
    let mut refused: Vec<RefusedWrite> = Vec::new();
    for commit in source.replica.refused_commits(TABLE)? {
        let name = commit
            .rows
            .iter()
            .filter(|(table, _)| table == TABLE)
            .find_map(|(_, row)| contract::name_of(row.get("key")?.as_str()?));
        if let Some(name) = name {
            refused.push(RefusedWrite {
                commit_id: commit.commit_id.clone(),
                name: name.to_owned(),
                code: commit.rejection.code,
            });
        }
    }
    // The journal names no row of a removal: it is found by the row, which stands.
    let rows = source.replica.query(
        "SELECT key FROM config_values WHERE key LIKE 'connections/%'",
        &[],
    )?;
    for row in rows {
        let Some(key) = row.get("key").and_then(Value::as_str) else {
            continue;
        };
        let Some(name) = contract::name_of(key) else {
            continue;
        };
        for write in source.replica.row_writes(TABLE, key, None)?.refused {
            if !refused.iter().any(|one| one.commit_id == write.commit_id) {
                refused.push(RefusedWrite {
                    commit_id: write.commit_id,
                    name: name.to_owned(),
                    code: write.rejection.code,
                });
            }
        }
    }
    Ok(refused)
}

fn why(code: &str) -> NotPublished {
    match code {
        CONFLICT => NotPublished::ChangedElsewhere,
        code if code == Refusal::ConfigWriterRefused.code() => NotPublished::NotOwner,
        _ => NotPublished::Refused,
    }
}

const NOT_OWNER: &str =
    "Only an owner of this drive changes its connections, and the server says you are none.";

/// Why a change was not taken, in the words of this list.
fn sentence(why: &NotPublished) -> &'static str {
    match why {
        NotPublished::NotOwner => NOT_OWNER,
        NotPublished::OperatorOnly => {
            "Only the operator of your keeper server changes this drive's connections."
        }
        NotPublished::DeviceRemoved => {
            "The server does not recognise this device, so nothing can be changed here."
        }
        NotPublished::NamesDrive => {
            "Not saved. The text names a drive, and shared settings may not."
        }
        NotPublished::ChangedElsewhere => {
            "Not saved. It was changed elsewhere first. This is how it stands; make your change \
             again."
        }
        NotPublished::TooLong => "Not saved. The connection is too long.",
        _ => "Not saved. The server did not accept it.",
    }
}
