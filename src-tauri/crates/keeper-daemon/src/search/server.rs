//! One domain's side of what is fetched for the search index: the ways the file
//! may have come here meanwhile, and [`Files::bring`].

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use keeper_files::quiet::{Outcome, Refusals, Sought};
use keeper_files::{Files, Layout};
use keeper_hq_client::Hq;
use keeper_ports::{LinkState, ReplicaState, Source};
use keeper_search::fetch::{Brought, Drive};
use keeper_search::Entry;
use tokio::sync::{mpsc::UnboundedSender, watch};

use super::lock;
use crate::desktop::Shell;

/// The files of a domain on its server.
pub(super) struct OnServer {
    domain: String,
    source: Source,
    hq: Arc<Hq>,
    shell: Arc<dyn Shell>,
    /// It outlives a binding: whatever binding asks, a refused file is not
    /// asked for again.
    refusals: Arc<Refusals>,
    #[cfg(feature = "native-kce")]
    pub(super) snapshot: Option<Arc<keeper_hq_client::kce::Snapshot>>,
    /// Opened for the first file, and then kept.
    opened: Mutex<Option<Arc<Files>>>,
    /// Tells the index of a file whose bytes were here already.
    here: UnboundedSender<String>,
}

impl OnServer {
    #[cfg_attr(not(feature = "native-kce"), allow(unused_variables))]
    pub(super) fn new(
        server: &str,
        source: &Source,
        hq: &Arc<Hq>,
        shell: &Arc<dyn Shell>,
        refusals: &Arc<Refusals>,
        here: UnboundedSender<String>,
    ) -> Self {
        Self {
            domain: source.database.clone(),
            source: source.clone(),
            hq: Arc::clone(hq),
            shell: Arc::clone(shell),
            refusals: Arc::clone(refusals),
            #[cfg(feature = "native-kce")]
            snapshot: keeper_hq_client::kce::Snapshot::of(server, source).map(Arc::new),
            opened: Mutex::default(),
            here,
        }
    }

    fn link(&self) -> LinkState {
        self.source.replica.state().link
    }

    /// Whether the context engine has the text, or will in a moment. A snapshot
    /// that is not there and not on its way promises nothing: an engine follows
    /// one domain, and this may be another.
    #[cfg(feature = "native-kce")]
    fn lent(&self, entry: &Entry) -> Option<Brought> {
        use keeper_hq_client::kce::{Held, Lease};
        let snapshot = self.snapshot.as_ref()?;
        match snapshot.read(&entry.id, &entry.content_id) {
            Held::Here(_) => Some(Brought::Settled { heard: false }),
            Held::Soon => Some(Brought::Awaited),
            Held::No => (snapshot.lease() == Lease::Renewing).then_some(Brought::Awaited),
        }
    }

    #[cfg(not(feature = "native-kce"))]
    fn lent(&self, _: &Entry) -> Option<Brought> {
        None
    }

    /// The domain's files with their transfer; `None` while it is not linked.
    fn opened(&self) -> Option<Arc<Files>> {
        let mut opened = lock(&self.opened);
        if opened.is_none() {
            match self.shell.open_files_to_fetch(&self.hq, &self.domain) {
                Ok(files) => *opened = Some(Arc::new(files)),
                Err(error) => {
                    tracing::debug!(domain = %self.domain, %error, "search: nothing can be fetched yet");
                }
            }
        }
        opened.clone()
    }

    fn token(&self) -> Option<String> {
        Some(self.hq.domain_link(&self.domain)?.token)
    }
}

impl Drive for OnServer {
    fn domain(&self) -> &str {
        &self.domain
    }

    fn states(&self) -> watch::Receiver<ReplicaState> {
        self.source.replica.watch()
    }

    fn place(&self) -> Option<PathBuf> {
        let (_, state) = self.hq.files_state(&self.domain)?;
        Some(Layout::under(&state).cache_dir)
    }

    fn bring(&self, entry: &Entry) -> Brought {
        // Let go by its owner, refused, or removed: the next binding says what
        // is fetched from then on.
        if matches!(self.link(), LinkState::Refused | LinkState::Closed) || self.hq.removed() {
            return Brought::Over;
        }
        if let Some(lent) = self.lent(entry) {
            return lent;
        }
        let (Some(files), Some(token)) = (self.opened(), self.token()) else {
            return Brought::Away;
        };
        let sought = Sought {
            entry: &entry.id,
            content_id: &entry.content_id,
            size: entry.size,
        };
        // One that is no note and no source code any more is let be.
        let still = |row: &keeper_files_api::rows::Entry| {
            let now = Entry {
                name: row.name.clone(),
                media_type: row.media_type.clone(),
                ..entry.clone()
            };
            now.is_note() || now.is_code()
        };
        match files.bring(sought, still, &token, &self.refusals, || self.link()) {
            Ok(Outcome::Here) => {
                let _ = self.here.send(entry.id.clone());
                Brought::Settled { heard: false }
            }
            Ok(Outcome::NotWanted) => Brought::Settled { heard: false },
            Ok(Outcome::Fetched | Outcome::Refused) => Brought::Settled { heard: true },
            Ok(Outcome::Left) => Brought::Over,
            Ok(Outcome::Away) | Err(_) => Brought::Away,
        }
    }
}
