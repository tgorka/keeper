//! One domain's side of what `serve` has fetched for its search index: the ways
//! the file may have come here meanwhile, and [`Files::bring`] with the token
//! `serve` was started with.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use keeper_files::quiet::{Outcome, Refusals, Sought};
use keeper_files::{Files, Layout};
use keeper_ports::{LinkState, ReplicaState, Source};
use keeper_search::fetch::{Brought, Drive};
use keeper_search::Entry;
use tokio::sync::{mpsc::UnboundedSender, watch};

use super::lock;

/// The files of a domain on its server.
pub(super) struct OnServer {
    /// The directory `serve` keeps.
    pub(super) state: PathBuf,
    /// The server's address, as the index's own [`Files`] names it: what is
    /// told of an arrival goes by it.
    pub(super) server: String,
    pub(super) source: Source,
    pub(super) token: String,
    /// It outlives an opening: a refused file is not asked for again.
    pub(super) refusals: Arc<Refusals>,
    #[cfg(feature = "native-kce")]
    pub(super) snapshot: Option<Arc<keeper_hq_client::kce::Snapshot>>,
    /// Opened for the first file, and then kept.
    pub(super) opened: Mutex<Option<Arc<Files>>>,
    /// Tells the index of a file whose bytes were here already.
    pub(super) here: UnboundedSender<String>,
}

impl OnServer {
    fn link(&self) -> LinkState {
        self.source.replica.state().link
    }

    /// Whether the context engine has the text, or will in a moment. A snapshot
    /// that is not there and not on its way promises nothing: an engine follows
    /// one domain, and this may be another, as a group's is.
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

    /// The domain's files with their transfer; `None` until the server has said
    /// where its store is.
    fn opened(&self) -> Option<Arc<Files>> {
        let mut opened = lock(&self.opened);
        if opened.is_none() {
            let files =
                crate::files::to_fetch(&self.state, &self.server, &self.source, &self.token);
            match files {
                Ok(files) => *opened = files.map(Arc::new),
                Err(error) => {
                    tracing::debug!(domain = %self.source.database, %error, "search: nothing can be fetched yet");
                }
            }
        }
        opened.clone()
    }
}

impl Drive for OnServer {
    fn domain(&self) -> &str {
        &self.source.database
    }

    fn states(&self) -> watch::Receiver<ReplicaState> {
        self.source.replica.watch()
    }

    fn place(&self) -> Option<PathBuf> {
        let files = self.state.join(format!("{}.files", self.source.database));
        Some(Layout::under(&files).cache_dir)
    }

    fn bring(&self, entry: &Entry) -> Brought {
        // Let go by its owner, or refused: the next opening says what is fetched
        // from then on.
        if matches!(self.link(), LinkState::Refused | LinkState::Closed) {
            return Brought::Over;
        }
        if let Some(lent) = self.lent(entry) {
            return lent;
        }
        let Some(files) = self.opened() else {
            return Brought::Away;
        };
        let sought = Sought {
            entry: &entry.id,
            content_id: &entry.content_id,
            size: entry.size,
        };
        // One that is a note no more is let be.
        let still = |row: &keeper_files_api::rows::Entry| {
            let now = Entry {
                name: row.name.clone(),
                media_type: row.media_type.clone(),
                ..entry.clone()
            };
            now.is_note()
        };
        match files.bring(sought, still, &self.token, &self.refusals, || self.link()) {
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
