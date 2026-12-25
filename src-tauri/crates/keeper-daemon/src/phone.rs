//! The phone's and the tablet's half of the composition (story keeperbook 4.1, D-108, D-116): the
//! files module and the graph's map bound to the domains this device holds, for keeper's own window.
//!
//! `files.*` and `files.live_*` answer as on a laptop, live files over the replica's own
//! connection. Of the graph only what the River view reads answers ([`GraphMap`]), over the replica
//! and without a connection: no operation that changes the graph exists here. Nothing else is bound:
//! no search index, notes, jobs, sessions, wire, A2UI, companion or messages module, and `app.home`
//! stays unavailable (`check:android-graph`, `check:ios-graph`).
//!
//! It compiles on every target and is tested on Linux; only the shell of a phone calls it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use keeper_files::Files;
use keeper_graph::module::{DomainBinding, GraphMap};
use keeper_hq_client::Hq;
use keeper_runtime::{ClosedHost, Runtime};
use keeper_runtime_api::Listener;
use tokio::sync::watch;

use crate::held::{files_module, server_and_state, Holder};
use crate::{info, modules, Core};

/// What a phone's shell lends the composition.
pub trait Phone: Send + Sync + 'static {
    /// The agents server, once the shell has started it.
    fn hq(&self) -> Option<Arc<Hq>>;
    /// Whether that start has finished (opened, or failed): until then a call
    /// for a domain's operation keeps waiting for the first binding.
    fn hq_ready(&self) -> bool;
    /// `domain` opened as `keeper-files` reads it.
    fn open_files(&self, hq: &Hq, domain: &str) -> Result<Files, String>;
}

impl Holder for dyn Phone {
    fn held_hq(&self) -> Option<Arc<Hq>> {
        self.hq()
    }
    fn held_ready(&self) -> bool {
        self.hq_ready()
    }
    fn held_files(&self, hq: &Hq, domain: &str) -> Result<Files, String> {
        self.open_files(hq, domain)
    }
}

impl Core {
    /// Bind the files module and the map to what `phone` holds and make it live, unless it
    /// is bound to that already: answers whether it bound. Reads `keeper.db`:
    /// run it off the async runtime ([`Core::follow_phone`] does).
    pub fn bind_phone(&self, data_dir: &Path, phone: &Arc<dyn Phone>) -> Result<bool, String> {
        self.bind_once(data_dir, &**phone, || {
            let hq = phone.hq();
            let sources = hq.as_ref().map(|hq| hq.sources()).unwrap_or_default();
            let (server, state) = server_and_state(data_dir);
            let files = files_module(
                data_dir,
                phone,
                hq.as_ref(),
                &server,
                &sources,
                &self.live_files,
            );
            let map = GraphMap::new(
                state,
                sources
                    .iter()
                    .map(|source| DomainBinding {
                        server: server.clone(),
                        database: source.database.clone(),
                        actor: source.actor.clone(),
                        client: source.client.clone(),
                        source: Ok(source.clone()),
                    })
                    .collect(),
            );
            let domains = sources
                .into_iter()
                .map(|source| keeper_app_api::DomainVm {
                    server: server.clone(),
                    domain: source.database,
                })
                .collect();
            let (runtime, local) = Runtime::build(
                info(self.build.clone(), domains, self.reserved_actions.clone()),
                modules(
                    keeper_runtime::app_module(),
                    Some(vec![Arc::new(files), Arc::new(map)]),
                    Vec::new(),
                ),
            )
            .map_err(|error| error.to_string())?;
            // No socket: whoever is not the person reaches nothing.
            self.replace(runtime, local, Arc::new(ClosedHost(Listener::App)));
            Ok(())
        })
    }

    /// [`Core::bind_phone`] now, and again whenever what `phone` holds changes,
    /// until `quit` turns `true`. Must run inside a tokio runtime.
    pub async fn follow_phone(
        self: Arc<Self>,
        data_dir: PathBuf,
        phone: Arc<dyn Phone>,
        quit: watch::Receiver<bool>,
    ) {
        let bind = {
            let (core, phone) = (Arc::clone(&self), Arc::clone(&phone));
            Arc::new(move || core.bind_phone(&data_dir, &phone))
        };
        self.follow_held(phone, bind, quit).await;
    }
}
