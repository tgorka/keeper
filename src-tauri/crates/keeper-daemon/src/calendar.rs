//! What keeper's core lends the calendar module of each domain it holds (D-62,
//! D-69): the agenda files of its drive through keeper-files, since when a connection
//! that brings a calendar is late, the drive's recordings ([`known`]), what is tied to an
//! event ([`graph`]) and a day's journal page ([`journal`]). Composed where the other
//! modules over the domains are; never on a phone.
//!
//! Everything here is one domain's: a binding holds that domain's replica and no
//! other. Only the person's [`graph::Hand`] writes, through the graph and the files as
//! any edit of theirs does.

mod graph;
mod journal;
mod known;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use chrono::NaiveDate;
use keeper_calendar::journal::{Note, Place};
use keeper_calendar::module::{CalendarBinding, CalendarModule};
use keeper_calendar::ties::{Recording, Tie};
use keeper_calendar::{Connection, Drive, Found, Hand};
use keeper_calendar_api::agenda::{file_name, FOLDER, MAX_BYTES};
use keeper_calendar_api::MAX_CALENDARS;
use keeper_files::{Files, FilesError, Layout, Target, DOMAIN_VARIABLE, DRIVE_VARIABLE};
use keeper_files_api::ids::drive_key;
use keeper_files_api::rows::{Entry, Kind};
use keeper_graph::module::GraphFacade;
use keeper_hq_client::Hq;
use keeper_jobs::{Jobs, PAGE_VARIABLE};
use keeper_jobs_api::model::{Job, JobClaim, JobState};
use keeper_ports::{LinkState, ReplicaError, Source, Unit};
use keeper_private::Door;
use keeper_runtime_api::Decide;
use keeper_settings_api::connections::{self, Document, OpenRun, Runs, JOB_KIND};
use serde_json::{json, Value};

use crate::desktop::Shell;

/// The drive the agendas are in where a domain has several: the one a connection's
/// folder is in (D-56).
const MAIN_DRIVE: &str = "main";
/// What an `include` line of a connection that brings a calendar begins with.
const CALENDAR: &str = "calendar:";

const ARRIVING: &str = "Its files are not all on this device yet.";
const NOT_HERE: &str = "It is not on this device, and the server did not bring it now.";
const NOT_READ: &str = "It could not be read.";
const TOO_LARGE: &str = "It is larger than an agenda may be.";
const NO_DRIVE: &str = "This domain has no drive to write in.";
const AWAY: &str = "The server could not be reached, so nothing was changed.";
const TOO_MANY: &str = "The drive has more calendars than keeper shows: the rest are left out.";

/// The calendar module over the domains of `sources`, paired with `server`, whose graphs
/// `graph` changes.
pub(crate) fn module(
    shell: &Arc<dyn Shell>,
    hq: Option<&Arc<Hq>>,
    server: &str,
    sources: &[Source],
    graph: &Arc<GraphFacade>,
    door: &Door,
) -> CalendarModule {
    let bindings = |door: Option<&Door>| -> Vec<CalendarBinding> {
        let each = hq.into_iter().flat_map(|hq| {
            sources.iter().map(|source| CalendarBinding {
                server: server.to_owned(),
                domain: source.database.clone(),
                drive: Arc::new(Held {
                    shell: Arc::clone(shell),
                    hq: Arc::clone(hq),
                    server: server.to_owned(),
                    source: door.map_or_else(|| source.clone(), |door| door.source(server, source)),
                    graph: door.map_or_else(|| Arc::clone(graph), |_| graph.for_others()),
                    door: door.cloned(),
                }),
            })
        });
        each.collect()
    };
    CalendarModule::new(bindings(None)).for_others(bindings(Some(door)))
}

/// One domain as this process holds it.
struct Held {
    shell: Arc<dyn Shell>,
    hq: Arc<Hq>,
    /// Its server's address, as the graph module's binding has it.
    server: String,
    source: Source,
    graph: Arc<GraphFacade>,
    /// What stands between the domain and whoever it is read for; `None` for the
    /// person.
    door: Option<Door>,
}

/// Whether `error` says that this replica holds no graph.
fn no_graph(error: &ReplicaError) -> bool {
    error.to_string().contains("no such table")
}

/// Why a file was not read, for a person; the log has the rest.
fn sentence(path: &str, error: &FilesError) -> String {
    if let FilesError::Replica(ReplicaError::Remote { code, message, .. }) = error {
        if code == keeper_private::BEHIND {
            return message.clone();
        }
    }
    let away = matches!(
        error,
        FilesError::Offline(_) | FilesError::Unanswered(_) | FilesError::Replica(_)
    );
    tracing::info!(%path, %error, "an agenda was not read");
    if away { NOT_HERE } else { NOT_READ }.to_owned()
}

/// The text of the file `entry`, brought here first when only the server has it.
fn text_of(files: &Files, path: &str, entry: &Entry) -> Result<String, String> {
    if entry.kind != Kind::File {
        return Err(NOT_READ.to_owned());
    }
    // A larger one is not fetched to find that out.
    if entry.size.is_some_and(|size| size > MAX_BYTES) {
        return Err(TOO_LARGE.to_owned());
    }
    let fetched = files
        .get(&Target::Entry(entry.id.clone()), &mut |_| {})
        .map_err(|error| sentence(path, &error))?;
    std::fs::read_to_string(&fetched.file).map_err(|error| {
        tracing::info!(%path, %error, "an agenda was not read");
        NOT_READ.to_owned()
    })
}

/// Whether the person left `source`'s domain on this device.
fn was_left(hq: &Hq, source: &Source) -> bool {
    let domain = &source.database;
    hq.files_state(domain).is_some_and(|(server, state)| {
        keeper_files::local::has_left(&Layout::under(&state), &server, domain)
    })
}

/// The files of `source`'s domain, with what brings one here. While the server is away they
/// are read as they stand here: asking it for each would hold back what is here already.
pub(crate) fn files_of(shell: &dyn Shell, hq: &Arc<Hq>, source: &Source) -> Result<Files, String> {
    let domain = &source.database;
    let link = source.replica.state().link;
    if !matches!(link, LinkState::Connected | LinkState::Connecting) && !was_left(hq, source) {
        return shell.open_files_here(hq, domain);
    }
    shell.open_files(hq, domain).or_else(|why| {
        // Opening its files takes back that the person left it: one that was left is
        // not opened to look.
        if was_left(hq, source) {
            return Err(why);
        }
        shell.open_files_here(hq, domain).map_err(|_| why)
    })
}

impl Held {
    fn files(&self) -> Result<Files, String> {
        files_of(self.shell.as_ref(), &self.hq, &self.source).map(|files| self.lesser(files))
    }

    fn lesser(&self, files: Files) -> Files {
        match &self.door {
            Some(door) => files.behind(door),
            None => files,
        }
    }

    /// Its files as they stand here, with nothing asked of the server.
    fn here(&self) -> Result<Files, String> {
        let files = self
            .shell
            .open_files_here(&self.hq, &self.source.database)?;
        Ok(self.lesser(files))
    }

    /// The path this domain's own files stand beside.
    fn state(&self) -> Result<PathBuf, String> {
        let state = self.hq.files_state(&self.source.database);
        state
            .map(|(_, state)| state)
            .ok_or_else(|| NO_DRIVE.to_owned())
    }

    fn key_of(&self, drive: &str) -> String {
        drive_key(&self.source.database, drive)
    }

    /// Whether the server gave the rows of `unit` once: without them nothing is known,
    /// and what is missing is not gone.
    fn arrived(&self, table: &str, variable: &str, unit: &str) -> bool {
        self.source
            .replica
            .granted(table, variable)
            .is_ok_and(|units| units.iter().any(|one| one == unit))
    }

    /// The drive its agendas are in; `None` when it has none.
    fn drive(&self, files: &Files) -> Result<Option<String>, String> {
        let domain = &self.source.database;
        let drives = files.drives().map_err(|error| error.to_string())?;
        let names = drives.into_iter().map(|drive| drive.name).collect();
        let Some(drive) = drive_of(names) else {
            let known = self.arrived("files_head", DOMAIN_VARIABLE, domain);
            return if known {
                Ok(None)
            } else {
                Err(ARRIVING.to_owned())
            };
        };
        if self.arrived("files_entries", DRIVE_VARIABLE, &self.key_of(&drive)) {
            Ok(Some(drive))
        } else {
            Err(ARRIVING.to_owned())
        }
    }

    fn found(
        &self,
        files: &Files,
        drive: &str,
        months: &[String],
    ) -> Result<Vec<Found>, FilesError> {
        let at = Target::Path {
            drive: drive.to_owned(),
            path: FOLDER.to_owned(),
        };
        let folders = match files.list(&at) {
            Ok(listing) => listing.entries,
            // A drive without calendars.
            Err(FilesError::NotFound(_) | FilesError::NotAFolder(_)) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut calendars: Vec<(String, String)> = folders
            .into_iter()
            .filter(|folder| folder.entry.kind == Kind::Dir)
            .map(|folder| (folder.entry.name, folder.path))
            .collect();
        let mut found = Vec::new();
        if calendars.len() > MAX_CALENDARS {
            calendars.truncate(MAX_CALENDARS);
            found.push(Found {
                folder: String::new(),
                path: FOLDER.to_owned(),
                text: Err(TOO_MANY.to_owned()),
            });
        }
        for (folder, at) in calendars {
            for month in months {
                let path = format!("{at}/{}", file_name(month));
                let text = match files.resolve_path(drive, &path) {
                    Ok(entry) => text_of(files, &path, &entry),
                    // The calendar has no such month.
                    Err(FilesError::NotFound(_)) => continue,
                    Err(error) => Err(sentence(&path, &error)),
                };
                found.push(Found {
                    folder: folder.clone(),
                    path,
                    text,
                });
            }
        }
        Ok(found)
    }

    /// The connections' documents of the domain, by name, with when each was
    /// written.
    fn documents(&self) -> Result<BTreeMap<String, (String, Option<u64>)>, String> {
        let rows = self
            .source
            .replica
            .query("SELECT key, value, updated_at_ms FROM config_values", &[])
            .map_err(|error| error.to_string())?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let name = connections::name_of(row.get("key")?.as_str()?)?;
                // The column holds JSON; a document is its string.
                let text = match row.get("value")? {
                    Value::String(raw) => serde_json::from_str(raw).unwrap_or_else(|_| raw.clone()),
                    _ => return None,
                };
                let written = row.get("updated_at_ms").and_then(Value::as_u64);
                Some((name.to_owned(), (text, written)))
            })
            .collect())
    }

    fn bringing(&self, now_ms: u64) -> Result<Vec<Connection>, String> {
        let documents = self.documents()?;
        let read = connections::read_all(
            documents
                .iter()
                .map(|(name, (text, _))| (name.as_str(), text.as_str())),
        );
        let calendars_of = |document: &Document| -> Vec<String> {
            let lines = document.include.iter();
            lines
                .filter_map(|line| line.strip_prefix(CALENDAR))
                .map(str::to_owned)
                .collect()
        };
        let bringing: Vec<_> = read
            .into_iter()
            .filter_map(|(name, read)| Some((name, read.ok()?)))
            .map(|(name, document)| (name, calendars_of(&document), document))
            .filter(|(_, calendars, _)| !calendars.is_empty())
            .collect();
        if bringing.is_empty() {
            return Ok(Vec::new());
        }
        let known = self.knows_the_runs(now_ms);
        let jobs = Jobs::new(self.source.clone(), &self.jobs_dir())
            .jobs()
            .map_err(|error| error.to_string())?;
        Ok(bringing
            .into_iter()
            .map(|(name, calendars, document)| {
                let written = documents.get(&name).and_then(|(_, written)| *written);
                let runs = runs_of(&jobs, &name, &document, now_ms);
                let late = connections::late_since_ms(document.every, &runs, written, now_ms)
                    .filter(|_| known);
                Connection {
                    account: document.account,
                    target: document.target,
                    calendars,
                    late_since_ms: late.and_then(|since| i64::try_from(since).ok()),
                }
            })
            .collect())
    }

    /// Whether every row that decides a run's lateness is here, as
    /// `keeper-cli connections` waits for them: the server is heard, and it gave the
    /// open runs and those of this month and the last. They are held from here on.
    fn knows_the_runs(&self, now_ms: u64) -> bool {
        let replica = &self.source.replica;
        let pages = Jobs::pages(&self.source.database, now_ms);
        for page in &pages {
            if let Err(error) = replica.subscribe(Unit::of(PAGE_VARIABLE, page)) {
                tracing::info!(%error, "the runs of a connection are not followed");
            }
        }
        replica.state().link == LinkState::Connected
            && pages
                .iter()
                .all(|page| self.arrived("jobs", PAGE_VARIABLE, page))
    }

    /// Where the domain's queue of job commands is. Reading the jobs leaves it alone.
    /// Those of `recordings` whose folder the domain still has.
    fn present(&self, mut recordings: Vec<Recording>) -> Result<Vec<Recording>, String> {
        let entries: Vec<&str> = recordings.iter().map(|one| one.entry.as_str()).collect();
        let rows = self
            .source
            .replica
            .query(
                "SELECT id FROM files_entries WHERE domain = ?1 AND lifecycle = 'live' \
                 AND id IN (SELECT value FROM json_each(?2))",
                &[
                    json!(self.source.database),
                    json!(json!(entries).to_string()),
                ],
            )
            .map_err(|error| error.to_string())?;
        let live: BTreeSet<&str> = rows
            .iter()
            .filter_map(|row| row.get("id")?.as_str())
            .collect();
        recordings.retain(|one| live.contains(one.entry.as_str()));
        Ok(recordings)
    }

    fn jobs_dir(&self) -> PathBuf {
        self.hq
            .files_state(&self.source.database)
            .map(|(_, state)| state.with_extension("jobs"))
            .unwrap_or_default()
    }
}

/// The drive a connection's folder is in: the only one beside the device log, or
/// `main`.
fn drive_of(mut names: Vec<String>) -> Option<String> {
    names.retain(|name| name != keeper_files_api::RESERVED_DRIVE);
    match names.as_slice() {
        [_] => names.pop(),
        _ => names.into_iter().find(|name| name == MAIN_DRIVE),
    }
}

/// What the runs of the connection `name` come to, as `keeper-cli connections ls`
/// counts them.
fn runs_of(jobs: &[(Job, Option<JobClaim>)], name: &str, document: &Document, now_ms: u64) -> Runs {
    let own: Vec<_> = jobs
        .iter()
        .filter_map(|(job, claim)| {
            let params = job.input.as_ref()?.get("params")?;
            let word = |key: &str| params.get(key)?.as_str();
            (job.kind == JOB_KIND && word("connection") == Some(name))
                .then(|| (job, claim.as_ref(), word("runner")))
        })
        .collect();
    let mut open: Option<OpenRun> = None;
    for (job, claim, runner) in &own {
        let held = job.state == JobState::Claimed
            && claim.is_some_and(|claim| !keeper_jobs_api::transition::lapsed(claim, now_ms));
        if held {
            open = Some(OpenRun::Running);
            break;
        }
        // One that waits for a machine the document no longer names is nobody's.
        if !job.state.is_terminal() && *runner == Some(document.runner.as_str()) {
            let since_ms = match open {
                Some(OpenRun::Waiting { since_ms }) => since_ms.min(job.submitted_at_ms),
                _ => job.submitted_at_ms,
            };
            open = Some(OpenRun::Waiting { since_ms });
        }
    }
    Runs {
        last_ended_ms: own.iter().filter_map(|(job, ..)| job.ended_at_ms).max(),
        open,
    }
}

impl Drive for Held {
    fn agendas(&self, months: &[String]) -> Result<Vec<Found>, String> {
        let files = self.files()?;
        match self.drive(&files)? {
            Some(drive) => self
                .found(&files, &drive, months)
                .map_err(|error| error.to_string()),
            None => Ok(Vec::new()),
        }
    }

    fn tied(&self, urls: &[&str]) -> BTreeSet<String> {
        let rows = self.source.replica.query(
            // A node whose ties were all taken away has nothing tied to it any more.
            "SELECT DISTINCT json_extract(n.properties, '$.\"$locator\".locator') AS url \
             FROM kg_nodes n LEFT JOIN kg_edges e ON e.graph = n.graph \
                 AND e.from_id = n.id AND e.type = ?3 \
             WHERE n.graph = ?1 AND n.kind = 'Resource' AND n.lifecycle = 'active' \
             AND n.merged_into_id IS NULL AND (e.id IS NULL OR e.lifecycle = 'active') \
             AND json_extract(n.properties, '$.\"$locator\".kind') = 'https' \
             AND json_extract(n.properties, '$.\"$locator\".locator') IN \
                 (SELECT value FROM json_each(?2))",
            &[
                json!(self.source.database),
                json!(json!(urls).to_string()),
                json!(keeper_graph::ui::ties::LINKS_TO),
            ],
        );
        match rows {
            Ok(rows) => rows
                .iter()
                .filter_map(|row| Some(row.get("url")?.as_str()?.to_owned()))
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "whether something is tied to a cancelled event is not known");
                BTreeSet::new()
            }
        }
    }

    fn connections(&self, now_ms: i64) -> Vec<Connection> {
        let now_ms = u64::try_from(now_ms).unwrap_or(0);
        self.bringing(now_ms).unwrap_or_else(|error| {
            tracing::warn!(%error, "how old a calendar is, is not known");
            Vec::new()
        })
    }

    fn recordings(&self, look: bool) -> Result<Vec<Recording>, String> {
        let state = self.state()?;
        // Nobody but the person looks for new ones: what is found is written down, and
        // what somebody else is not shown would be missing there.
        if !look || self.door.is_some() {
            let known = known::Known::read(&state).recordings();
            return self.present(known);
        }
        let files = self.files()?;
        match self.drive(&files)? {
            Some(drive) => known::Known::look(&files, &drive, &state),
            None => Ok(Vec::new()),
        }
    }

    fn decide(&self, entries: &[String]) {
        if let Ok(state) = self.state() {
            known::Known::decide(entries, &state);
        }
    }

    fn ties_of(&self, events: &[String]) -> Result<Vec<Tie>, String> {
        self.ties_of_events(events)
    }

    fn meetings_of(&self, entries: &[String]) -> Result<BTreeMap<String, Vec<Tie>>, String> {
        self.events_of_entries(entries)
    }

    fn notes_of(&self, day: NaiveDate) -> Result<Vec<Note>, String> {
        let files = self.here()?;
        match self.drive(&files)? {
            Some(drive) => journal::notes_of(&self.source, &files, &self.key_of(&drive), day),
            None => Ok(Vec::new()),
        }
    }

    fn place_of(&self, day: NaiveDate) -> Result<Place, String> {
        let files = self.here()?;
        match self.drive(&files)? {
            Some(drive) => journal::place_of(&self.source, &files, &drive, day),
            None => Ok(Place::Closed(NO_DRIVE.to_owned())),
        }
    }

    fn hand<'a>(&'a self, by: &'a Decide) -> Box<dyn Hand + 'a> {
        Box::new(graph::Hand { held: self, by })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Option<String> {
        drive_of(names.iter().map(|name| (*name).to_owned()).collect())
    }

    #[test]
    fn the_drive_is_the_only_one_or_main() {
        let log = keeper_files_api::RESERVED_DRIVE;
        assert_eq!(names(&["papers"]).as_deref(), Some("papers"));
        assert_eq!(names(&["papers", log]).as_deref(), Some("papers"));
        assert_eq!(
            names(&["archive", "main", "papers"]).as_deref(),
            Some("main")
        );
        assert_eq!(names(&["archive", "papers"]), None);
        assert_eq!(names(&[log]), None);
        assert_eq!(names(&[]), None);
    }

    const NOW: u64 = 1_000_000_000;

    fn job(connection: &str, runner: &str, state: &str, ended: Option<u64>) -> Job {
        serde_json::from_value(json!({
            "id": "01JOB00000000000000000000A", "domain": "alpha", "page_key": "alpha/open",
            "kind": JOB_KIND, "input": {"refs": [], "params": {
                "connection": connection, "runner": runner, "reason": "schedule"
            }},
            "input_blob": null, "input_digest": "d", "runs_on": "node:connection",
            "state": state, "attempt": 1, "max_attempts": 3, "not_before_ms": 0,
            "plan_blob": null, "plan_attempt_id": null, "note": null, "result": null,
            "result_blob": null, "effects": null, "error_code": null, "error_sentence": null,
            "submitter_actor": "r", "submitter_client": "r", "submitter_context": null,
            "submitted_at_ms": 500, "updated_at_ms": 500, "ended_at_ms": ended,
            "cancel_requested_at_ms": null, "revision": 1, "author_actor": "r",
            "author_client": "r",
        }))
        .expect("a job")
    }

    fn claim(renewed: u64, released: bool) -> JobClaim {
        serde_json::from_value(json!({
            "job_id": "01JOB00000000000000000000A", "domain": "alpha", "page_key": "alpha/open",
            "holder_actor": "r", "holder_client": "r",
            "attempt_id": "01JATTEMPT0000000000000000", "epoch": 1, "lease_ms": 1_000,
            "acquired_at_ms": 1, "renewed_at_ms": renewed, "released": released, "revision": 1,
            "author_actor": "r", "author_client": "r",
        }))
        .expect("a claim")
    }

    /// As `keeper-cli connections ls` counts: a run under way speaks for the connection,
    /// one that was cut waits again, and one placed with a machine the document no
    /// longer names is nobody's.
    #[test]
    fn a_connections_runs_are_counted_as_its_runner_counts_them() {
        let text = "version = 1\nprovider = \"google\"\naccount = \"Ada\"\n\
                    include = [\"calendar:primary\"]\nrunner = \"here\"\n\
                    target = \"calendar/agenda\"\n";
        let document = connections::parse("dates", text).expect("a document");
        let runs = |jobs: &[(Job, Option<JobClaim>)]| runs_of(jobs, "dates", &document, NOW);
        let ended = |at| (job("dates", "here", "succeeded", Some(at)), None);
        let waiting = Some(OpenRun::Waiting { since_ms: 500 });

        assert_eq!(runs(&[]), Runs::default());
        assert_eq!(runs(&[ended(7), ended(9)]).last_ended_ms, Some(9));
        // A run that failed ended too, and another connection's is not this one's.
        assert_eq!(
            runs(&[
                (job("dates", "here", "dead", Some(8)), None),
                (job("others", "here", "succeeded", Some(99)), None),
            ])
            .last_ended_ms,
            Some(8)
        );
        let open = |state, runner, claim| runs(&[(job("dates", runner, state, None), claim)]).open;
        assert_eq!(open("queued", "here", None), waiting);
        assert_eq!(open("queued", "elsewhere", None), None);
        let held = claim(NOW - 10, false);
        assert_eq!(
            open("claimed", "here", Some(held.clone())),
            Some(OpenRun::Running)
        );
        // Under way on the former machine still.
        assert_eq!(
            open("claimed", "elsewhere", Some(held.clone())),
            Some(OpenRun::Running)
        );
        assert_eq!(open("claimed", "here", Some(claim(5, false))), waiting);
        assert_eq!(open("claimed", "here", Some(claim(NOW, true))), waiting);
        assert_eq!(open("claimed", "elsewhere", Some(claim(5, false))), None);
        assert_eq!(
            runs(&[
                (job("dates", "here", "queued", None), None),
                (job("dates", "here", "claimed", None), Some(held)),
                ended(9),
            ]),
            Runs {
                last_ended_ms: Some(9),
                open: Some(OpenRun::Running),
            }
        );
    }
}
