//! `companion.settings` (`secret`, E01-REQ-16), for keeper's main window
//! alone: what Settings shows before the person chooses, and what they chose.
//! While the switch is off, or no server is composed, nothing of the server's
//! is in it; what the person chose is keeper's own memory, and is told
//! whatever the server does, so that a yes can always be taken back.

use keeper_companion_api::{
    CompanionChoiceVm, CompanionDriveVm, CompanionReaderVm, CompanionServerVm, CompanionSettingsVm,
    KeepScope, OtherMachinesVm, ThreadProjectVm,
};
use keeper_ports::companion::{Consent, ConsentScope, DriveFacts, Drives, ProjectRecord, Reader};

use crate::history::consent;
use crate::status::{seen, Seen};
use crate::{machines, Companion, Fault};

/// `companion.settings`.
pub async fn settings(companion: &Companion) -> Result<CompanionSettingsVm, Fault> {
    let Seen {
        mut status,
        facts,
        access_ends_at_ms,
        mut choices,
    } = seen(companion).await;
    if facts.is_none() {
        choices = consent::remembered(companion).await;
    }
    let mut server = facts.map(|facts| CompanionServerVm {
        version: companion.clean(&facts.version),
        origin: facts.origin,
        access_ends_at_ms,
    });
    let drives = companion.drives();
    let drives = tokio::task::spawn_blocking(move || {
        let held = drives.drives().into_iter();
        held.map(|one| drive(drives.as_ref(), one)).collect()
    })
    .await
    .unwrap_or_default();
    // The switch may have gone off meanwhile: then nothing of the server's is
    // shown.
    let asked = companion.server().is_ok();
    if !asked && server.take().is_some() {
        status = crate::status::status(companion).await;
    }
    let other_machines = if asked && status.connected {
        machines::access(companion).await
    } else {
        OtherMachinesVm::default()
    };
    Ok(CompanionSettingsVm {
        status,
        server,
        other_machines,
        projects: if asked {
            projects(companion)
        } else {
            Vec::new()
        },
        choices: choices
            .into_iter()
            .map(|choice| chosen(companion, choice))
            .collect(),
        drives,
    })
}

/// The project `id` of the home `environment` as a session's README names it in
/// `t3_projects`: `<environment>/<project>`.
#[must_use]
pub fn project_key(environment: &str, id: &str) -> String {
    format!("{environment}/{id}")
}

/// `project` of the home `environment` as a row and Settings show it: its folder's
/// last name alone.
#[must_use]
pub fn project_vm(
    companion: &Companion,
    environment: &str,
    project: &ProjectRecord,
) -> ThreadProjectVm {
    let folder = project
        .workspace_root
        .as_deref()
        .and_then(|root| std::path::Path::new(root).file_name())
        .map(|name| companion.clean(&name.to_string_lossy()));
    ThreadProjectVm {
        id: project.id.clone(),
        key: project_key(environment, &project.id),
        title: companion.clean(&project.title),
        folder,
        pinned_at_ms: project.pinned_at_ms,
    }
}

fn projects(companion: &Companion) -> Vec<ThreadProjectVm> {
    let (home, known): (String, Vec<ProjectRecord>) = companion.listing(|listing| {
        let open = listing.projects().filter(|project| !project.archived);
        (listing.environment().to_owned(), open.cloned().collect())
    });
    let mut projects: Vec<ThreadProjectVm> = known
        .iter()
        .map(|project| project_vm(companion, &home, project))
        .collect();
    projects.sort_by(|a, b| (&a.title, &a.id).cmp(&(&b.title, &b.id)));
    projects
}

fn chosen(companion: &Companion, choice: Consent) -> CompanionChoiceVm {
    let (scope, project_id) = match choice.scope {
        ConsentScope::Project(id) => (KeepScope::Project, Some(id)),
        ConsentScope::All => (KeepScope::All, None),
    };
    let stopped = companion.health().of(&choice.drive);
    CompanionChoiceVm {
        scope,
        project_id,
        project_title: choice.project_title,
        drive: choice.drive,
        readers_seen: choice.readers,
        since_ms: choice.since_ms,
        stopped: stopped.map(crate::health::Stopped::reason),
    }
}

/// Where a new session's conversation goes in the sessions zone
/// (`docs/sessions.md`), for the hint Settings gives before the person chooses.
/// Each write asks for the very file it is about to write.
const NEW_CONVERSATION: &str = "active/new/conversations/new.md";

fn drive(drives: &dyn Drives, drive: DriveFacts) -> CompanionDriveVm {
    let new = drive
        .sessions
        .map(|zone| format!("{zone}/{NEW_CONVERSATION}"));
    let sessions_kept = drive.root.is_some()
        && new.is_some_and(|new| {
            drives.keeps_path(&drive.id, &new).unwrap_or_else(|_| {
                tracing::debug!("companion: whether a drive's sessions are kept here was not read");
                false
            })
        });
    let reader = |reader: Reader| CompanionReaderVm {
        id: reader.id,
        name: reader.name,
        agent: reader.agent,
    };
    CompanionDriveVm {
        id: drive.id,
        domain: drive.domain,
        name: drive.name,
        readers: drive
            .readers
            .map(|readers| readers.into_iter().map(reader).collect()),
        sessions_kept,
    }
}
