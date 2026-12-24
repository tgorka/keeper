//! The ports `keeperd` lends its inner core (story E05 S1): its own `Hq`
//! ([`crate::daemon_hq::DaemonHq`]), Files' opener with its transfer, and the
//! notes vaults keeper's window reports — `notes` stays the window's (vault
//! IO, AD-56), so keeperd only names the vaults it holds.

use std::sync::Arc;
use std::time::Duration;

use keeper_core::notes::index::IndexSnapshot;
use keeper_core_adapter::notes::{NoteBody, NotesVaults, VaultError};
use keeper_files::{Files, Layout};
use keeper_hq_client::{DomainLink, Hq};
use keeper_notes_api::{CreateAnswer, CreateInput, NoteHit, Revision};
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_replica::transfer::{HttpGrants, StoreTransfer, TransferConfig};

use crate::daemon_hq::DaemonHq;
use crate::desktop::Shell;
use crate::shell::ShellLink;

/// How long one request of a domain's transfer waits (the window's).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// `keeperd`'s ports.
pub struct DaemonPorts {
    hq: Option<DaemonHq>,
    link: ShellLink,
}

impl DaemonPorts {
    #[must_use]
    pub fn new(hq: Option<DaemonHq>, link: ShellLink) -> Self {
        Self { hq, link }
    }
}

impl Shell for DaemonPorts {
    fn hq(&self) -> Option<Arc<Hq>> {
        self.hq.as_ref().map(DaemonHq::hq)
    }

    fn hq_ready(&self) -> bool {
        self.hq.as_ref().is_none_or(DaemonHq::is_ready)
    }

    fn open_files(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        open_files(hq, domain)
    }

    fn open_files_here(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        open_files_here(hq, domain)
    }

    fn open_files_to_fetch(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        open_files_with(hq, domain, true, false)
    }

    fn vaults(&self) -> Arc<dyn NotesVaults> {
        Arc::new(WindowVaults(self.link.clone()))
    }
}

/// `domain` opened as `keeper-files` reads it, with its transfer, its head
/// and drives subscribed: the window's `files_readonly_ipc::open`, repeated
/// with no macOS open-file probe (the window's own code; `keeperd` shows no
/// file's open state).
pub fn open_files(hq: &Hq, domain: &str) -> Result<Files, String> {
    open_files_with(hq, domain, true, true)
}

/// `domain` opened as `keeper-files` reads it: with its transfer when
/// `transfer` (else from the replica and the cache alone), its head and
/// drives subscribed when `subscribe` (the window's `files_readonly_ipc`'s
/// `open`, `open_cached`).
pub fn open_files_with(
    hq: &Hq,
    domain: &str,
    transfer: bool,
    subscribe: bool,
) -> Result<Files, String> {
    let (link, files) = build(hq, domain, transfer)?;
    if !subscribe {
        return Ok(files);
    }
    let source = &link.source;
    for unit in keeper_files::units(&source.database, &source.actor, &source.client) {
        source
            .replica
            .subscribe(unit)
            .map_err(|error| error.to_string())?;
    }
    files
        .subscribe_drives()
        .map_err(|error| error.to_string())?;
    Ok(files)
}

/// `domain`'s files as this device holds them: no transfer, no subscription,
/// and a domain held but not linked (the server not reached yet) opens too.
pub fn open_files_here(hq: &Hq, domain: &str) -> Result<Files, String> {
    let held = hq.sources().into_iter().find(|s| s.database == domain);
    let (Some(source), Some((server, state_dir))) = (held, hq.files_state(domain)) else {
        return Err(format!("This device holds no copy of {domain}."));
    };
    Files::new(&server, source, None, &Layout::under(&state_dir)).map_err(|error| error.to_string())
}

/// What takes the mark of a person's own writing off a file of `link`'s
/// domain before other bytes go into it (D-59).
pub fn marks(link: &DomainLink) -> Arc<dyn keeper_ports::written::WrittenMarks> {
    Arc::new(keeper_graph::written::NodeMarks::new(
        link.graph_state.clone(),
        &link.server,
        link.source.clone(),
    ))
}

fn build(hq: &Hq, domain: &str, transfer: bool) -> Result<(DomainLink, Files), String> {
    let Some(link) = hq.domain_link(domain) else {
        // A domain the person left says so rather than "no copy" (119.1).
        let left = hq.files_state(domain).is_some_and(|(server, state_dir)| {
            keeper_files::local::has_left(&Layout::under(&state_dir), &server, domain)
        });
        return Err(if left {
            keeper_files_api::local::LEFT_SENTENCE.to_owned()
        } else {
            format!("This device holds no copy of {domain}.")
        });
    };
    let transfer: Option<Arc<dyn ScopedFileTransfer>> = if transfer {
        let grants = HttpGrants::new(&link.base_url, &link.token, REQUEST_TIMEOUT)
            .map_err(|error| error.to_string())?;
        let store = StoreTransfer::new(
            Arc::new(grants),
            &link.base_url,
            link.store.clone(),
            TransferConfig::contract(link.state_dir.join("plans")),
        )
        .map_err(|error| error.to_string())?;
        Some(Arc::new(store))
    } else {
        None
    };
    let files = Files::new(
        &link.server,
        link.source.clone(),
        transfer,
        &Layout::under(&link.state_dir),
    )
    .map_err(|error| error.to_string())?
    // A scheduled release slot is this device's local time (119.1).
    .with_probes(keeper_files::local::Probes {
        utc_offset_minutes: chrono::Local::now().offset().local_minus_utc() / 60,
        ..keeper_files::local::Probes::default()
    })
    .with_marks(marks(&link));
    Ok((link, files))
}

/// The vaults keeper's window reports holding: what reach names (the
/// window's report), read here and never opened — every vault read is the
/// window's, through the `notes` proxy.
struct WindowVaults(ShellLink);

fn windows() -> VaultError {
    VaultError::Unavailable("notes are read in keeper's window".to_owned())
}

impl NotesVaults for WindowVaults {
    fn vaults(&self) -> Vec<String> {
        self.0
            .report()
            .map(|report| report.vaults)
            .unwrap_or_default()
    }
    fn search(&self, _: &str, _: &str, _: usize) -> Result<Vec<NoteHit>, VaultError> {
        Err(windows())
    }
    fn read(&self, _: &str, _: &str) -> Result<NoteBody, VaultError> {
        Err(windows())
    }
    fn name(&self, _: &str) -> Option<String> {
        None
    }
    fn index(&self, _: &str) -> Result<Arc<IndexSnapshot>, VaultError> {
        Err(windows())
    }
    fn source(&self, _: &str, _: &str) -> Option<String> {
        None
    }
    fn history(&self, _: &str, _: &str, _: u32) -> Result<Vec<Revision>, VaultError> {
        Err(windows())
    }
    fn siblings(&self, _: &str, _: &str) -> Result<Vec<String>, VaultError> {
        Err(windows())
    }
    fn today(&self) -> String {
        chrono::Local::now().format("%Y-%m-%d").to_string()
    }
    fn now_ms(&self) -> i64 {
        i64::try_from(keeper_runtime::system_now_ms()).unwrap_or(i64::MAX)
    }
    fn create(&self, _: &str, _: &CreateInput) -> Result<CreateAnswer, VaultError> {
        Err(windows())
    }
    fn trash(&self, _: &str, _: &str) -> Result<(), VaultError> {
        Err(windows())
    }
    fn rename(&self, _: &str, _: &str, _: &str) -> Result<(), VaultError> {
        Err(windows())
    }
}
