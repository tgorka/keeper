//! What keeper's core lends the calendar module of each domain it holds (D-62):
//! the agenda files of its drive through keeper-files, whether something of its
//! graph is tied to an event, and since when a connection that brings a calendar is
//! late. Composed where the other modules over the domains are; never on a phone.
//!
//! Everything here is one domain's: a binding holds that domain's replica and no
//! other, and nothing is written, no node, no job and no file of the drive.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use keeper_calendar::module::{CalendarBinding, CalendarModule};
use keeper_calendar::{Connection, Drive, Found};
use keeper_calendar_api::agenda::{file_name, FOLDER, MAX_BYTES};
use keeper_calendar_api::MAX_CALENDARS;
use keeper_core::hq::Hq;
use keeper_files::{Files, FilesError, Layout, Target};
use keeper_files_api::rows::{Entry, Kind};
use keeper_jobs::Jobs;
use keeper_jobs_api::model::{Job, JobClaim, JobState};
use keeper_ports::Source;
use keeper_settings_api::connections::{self, Document, OpenRun, Runs, JOB_KIND};
use serde_json::{json, Value};

use crate::desktop::Shell;

/// The drive the agendas are in where a domain has several: the one a connection's
/// folder is in (D-56).
const MAIN_DRIVE: &str = "main";
/// What an `include` line of a connection that brings a calendar begins with.
const CALENDAR: &str = "calendar:";

const NOT_HERE: &str = "It is not on this device, and the server did not bring it now.";
const NOT_READ: &str = "It could not be read.";
const TOO_LARGE: &str = "It is larger than an agenda may be.";
const TOO_MANY: &str = "The drive has more calendars than keeper shows: the rest are left out.";

/// The calendar module over the domains of `sources`, paired with `server`.
pub(crate) fn module(
    shell: &Arc<dyn Shell>,
    hq: Option<&Arc<Hq>>,
    server: &str,
    sources: &[Source],
) -> CalendarModule {
    let bindings = hq.into_iter().flat_map(|hq| {
        sources.iter().map(|source| CalendarBinding {
            server: server.to_owned(),
            domain: source.database.clone(),
            drive: Arc::new(Held {
                shell: Arc::clone(shell),
                hq: Arc::clone(hq),
                source: source.clone(),
            }),
        })
    });
    CalendarModule::new(bindings.collect())
}

/// One domain as this process holds it.
struct Held {
    shell: Arc<dyn Shell>,
    hq: Arc<Hq>,
    source: Source,
}

/// Why a file was not read, for a person; the log has the rest.
fn sentence(path: &str, error: &FilesError) -> String {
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

impl Held {
    /// Its files, with what brings one here; as they stand here while the server was
    /// not reached yet.
    fn files(&self) -> Result<Files, String> {
        let domain = &self.source.database;
        self.shell.open_files(&self.hq, domain).or_else(|why| {
            // Opening its files takes back that the person left it: one that was left is
            // not opened to look.
            if self.was_left() {
                return Err(why);
            }
            self.shell
                .open_files_here(&self.hq, domain)
                .map_err(|_| why)
        })
    }

    fn was_left(&self) -> bool {
        let domain = &self.source.database;
        self.hq.files_state(domain).is_some_and(|(server, state)| {
            keeper_files::local::has_left(&Layout::under(&state), &server, domain)
        })
    }

    fn found(&self, files: &Files, months: &[String]) -> Result<Vec<Found>, FilesError> {
        let drives: Vec<String> = files
            .drives()?
            .into_iter()
            .map(|drive| drive.name)
            .filter(|name| name != keeper_files_api::RESERVED_DRIVE)
            .collect();
        let drive = match drives.as_slice() {
            [only] => only,
            several => match several.iter().find(|name| *name == MAIN_DRIVE) {
                Some(main) => main,
                None => return Ok(Vec::new()),
            },
        };
        let at = Target::Path {
            drive: drive.clone(),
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
        let jobs = Jobs::new(self.source.clone(), &self.jobs_dir())
            .jobs()
            .map_err(|error| error.to_string())?;
        Ok(bringing
            .into_iter()
            .map(|(name, calendars, document)| {
                let written = documents.get(&name).and_then(|(_, written)| *written);
                let late = runs_of(&jobs, &name, &document, now_ms).and_then(|runs| {
                    connections::late_since_ms(document.every, &runs, written, now_ms)
                });
                Connection {
                    target: document.target,
                    calendars,
                    late_since_ms: late.and_then(|since| i64::try_from(since).ok()),
                }
            })
            .collect())
    }

    /// Where the domain's queue of job commands is. Reading the jobs leaves it alone.
    fn jobs_dir(&self) -> PathBuf {
        self.hq
            .files_state(&self.source.database)
            .map(|(_, state)| state.with_extension("jobs"))
            .unwrap_or_default()
    }
}

/// What the runs of the connection `name` that this device knows of come to, as
/// `keeper-cli connections ls` counts them. `None`: it knows none, so it cannot say
/// that one is late; what stands in the drive did not come with these rows.
fn runs_of(
    jobs: &[(Job, Option<JobClaim>)],
    name: &str,
    document: &Document,
    now_ms: u64,
) -> Option<Runs> {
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
    let last_ended_ms = own.iter().filter_map(|(job, ..)| job.ended_at_ms).max();
    (last_ended_ms.is_some() || open.is_some()).then_some(Runs {
        last_ended_ms,
        open,
    })
}

impl Drive for Held {
    fn agendas(&self, months: &[String]) -> Result<Vec<Found>, String> {
        let files = self.files()?;
        self.found(&files, months)
            .map_err(|error| error.to_string())
    }

    fn tied(&self, urls: &[&str]) -> BTreeSet<String> {
        let rows = self.source.replica.query(
            "SELECT DISTINCT json_extract(properties, '$.\"$locator\".locator') AS url \
             FROM kg_nodes WHERE graph = ? AND kind = 'Resource' AND lifecycle = 'active' \
             AND merged_into_id IS NULL \
             AND json_extract(properties, '$.\"$locator\".kind') = 'https' \
             AND json_extract(properties, '$.\"$locator\".locator') IN \
                 (SELECT value FROM json_each(?))",
            &[json!(self.source.database), json!(json!(urls).to_string())],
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
}
