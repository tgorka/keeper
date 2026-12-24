//! What a domain's sync says at the graph's levels (D-78): whether this device
//! is in step with the server, and which files wait to be sent. It says neither
//! where a drive's folder is on this device nor what an error said: both may
//! hold a path outside the drives. A file that is new here has no name in it: no
//! row of the domain has it yet.

use keeper_graph_api::live::{counted, LivePart, LiveReads, LiveSaid};
use keeper_ports::LinkState;

use crate::module::FilesBinding;
use crate::queue::{Pending, PendingOp};
use crate::sync_view::bytes_text;
use crate::tree::is_for_logs;
use crate::{Files, FilesError, DRIVE_VARIABLE};

/// The most files told one by one.
const MOST: usize = 50;

struct Live(Vec<FilesBinding>);

/// What the sync of the domains of `bindings` says. Each is opened as this device
/// holds it, with no transfer and no subscription: a reading asks no server.
#[must_use]
pub fn part(bindings: Vec<FilesBinding>) -> LivePart {
    LivePart {
        module: "sync",
        title: "Sync",
        reads: std::sync::Arc::new(Live(bindings)),
    }
}

impl LiveReads for Live {
    fn now(&self, server: &str, domain: &str) -> Result<LiveSaid, String> {
        let mut bindings = self.0.iter();
        let binding = bindings
            .find(|one| one.server == server && one.domain == domain)
            .ok_or("this program does not follow it")?;
        let files = (binding.open)().map_err(|_| "its files do not open here")?;
        let puts = files
            .pending()
            .map_err(|_| "what waits to be sent could not be read")?;
        let state = files.source.replica.state();
        let listed = state.link == LinkState::Local
            || all_listed(&files).map_err(|_| "its drives could not be read")?;
        said(state.link, state.outbox, &puts, listed)
    }
}

/// Whether the rows of every drive the domain names are here.
fn all_listed(files: &Files) -> Result<bool, FilesError> {
    let replica = &files.source.replica;
    let here = replica.granted("files_entries", DRIVE_VARIABLE)?;
    let key = |name: &str| keeper_files_api::ids::drive_key(&files.at.domain, name);
    let drives = files.drives()?;
    Ok(drives.iter().all(|drive| here.contains(&key(&drive.name))))
}

/// `commits` are what was written here and the server has not acknowledged;
/// `listed` says that the rows of every drive are here.
fn said(
    link: LinkState,
    commits: usize,
    puts: &[Pending],
    listed: bool,
) -> Result<LiveSaid, String> {
    // The server has the bytes of one that landed.
    let (held_back, waiting): (Vec<&Pending>, Vec<&Pending>) = puts
        .iter()
        .filter(|put| !put.landed)
        .partition(|put| put.refused.is_some());
    let owed = commits + held_back.len() + waiting.len() > 0;
    let (brief, stands) = match link {
        LinkState::Connected if owed => ("sending", "is sending to its server"),
        LinkState::Connected if !listed => ("connected", "is connected to its server"),
        LinkState::Connected => ("in step", "is in step with its server"),
        LinkState::Connecting => ("connecting", "is connecting to its server"),
        LinkState::Offline => ("offline", "cannot reach its server now"),
        LinkState::Refused => (
            "refused by the server",
            "is not synced: the server does not let this device in",
        ),
        LinkState::Local => ("no server", "is on this device alone, with no server"),
        LinkState::Closed => return Err("this device has closed its copy".to_owned()),
    };
    let counts = [
        (held_back.len(), "file", "held back"),
        (waiting.len(), "file", "waiting"),
        (commits, "change", "waiting"),
    ];
    let mut more: Vec<String> = counts
        .into_iter()
        .filter(|(count, ..)| *count > 0)
        .map(|(count, what, word)| format!("{} {word}", counted(count, what)))
        .collect();
    if !listed {
        more.push("not all of its files are listed here yet".to_owned());
    }
    let with = |text: &str| -> String {
        let mut parts = vec![text.to_owned()];
        parts.extend(more.iter().cloned());
        parts.join(", ")
    };

    let line = |put: &&Pending| {
        let name = match &put.op {
            PendingOp::Create { .. } => "a new file",
            // Its name is the device's (D-94).
            PendingOp::Replace { .. } if is_for_logs(&put.drive) => "a log",
            PendingOp::Replace { name, .. } => name,
        };
        let stands = match put.refused {
            Some(_) => "held back, and tried again with the next sync",
            None => "waiting for the server to have it",
        };
        format!("{name} ({}): {stands}", bytes_text(put.size))
    };
    let mut lines: Vec<String> = held_back.iter().chain(&waiting).map(line).collect();
    if lines.len() > MOST {
        let more = counted(lines.len() - MOST, "more file");
        lines.truncate(MOST);
        lines.push(more);
    }
    Ok(LiveSaid {
        brief: with(brief),
        sentence: format!("This drive {}.", with(stands)),
        lines,
    })
}

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;
