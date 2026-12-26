//! The phone's and the tablet's half of the composition (story keeperbook 4.1, D-108, D-116): the
//! files module and the graph's map bound to the domains this device holds, for keeper's own window.
//!
//! `files.*` and `files.live_*` answer as on a laptop, live files over the replica's own
//! connection. Of the graph only what the River view reads answers ([`GraphMap`]), over the replica
//! and without a connection: no operation that changes the graph exists here. Its rows are asked for
//! when it is bound. Nothing else is bound:
//! no search index, notes, jobs, sessions, wire, A2UI, companion or messages module, and `app.home`
//! stays unavailable (`check:android-graph`, `check:ios-graph`).
//!
//! It compiles on every target and is tested on Linux; only the shell of a phone calls it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use keeper_files::Files;
#[cfg(unix)]
use keeper_graph::module::{DomainBinding, GraphMap};
use keeper_hq_client::Hq;
use keeper_runtime::{ClosedHost, Runtime};
use keeper_runtime_api::{Listener, Module};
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

/// The map over `sources`, whose graph rows are asked for: a replica is opened with its directory
/// alone, and a person may look at the map before any file is opened. Asking again changes nothing.
/// A device its server `removed` reads nothing of it, as it reads no file.
#[cfg(unix)]
fn map_over(
    server: &str,
    state: PathBuf,
    removed: bool,
    sources: &[keeper_ports::Source],
) -> GraphMap {
    let held = if removed { &[] } else { sources };
    ask_for_rows(held);
    let domains = held
        .iter()
        .map(|source| DomainBinding {
            server: server.to_owned(),
            database: source.database.clone(),
            actor: source.actor.clone(),
            client: source.client.clone(),
            source: Ok(source.clone()),
        })
        .collect();
    GraphMap::new(state, domains)
}

/// Ask for the graph's rows of each domain, beside the binding: a replica in the middle of a pull
/// answers only once that ends, and neither the files nor a page that is open wait for it. It holds
/// no replica open that a later binding has let go of.
#[cfg(unix)]
fn ask_for_rows(held: &[keeper_ports::Source]) {
    let domains: Vec<_> = held
        .iter()
        .map(|source| (source.database.clone(), Arc::downgrade(&source.replica)))
        .collect();
    if domains.is_empty() {
        return;
    }
    let asked = std::thread::Builder::new()
        .name("phone-map-rows".to_owned())
        .spawn(move || {
            for (domain, replica) in domains {
                let Some(replica) = replica.upgrade() else {
                    continue;
                };
                if let Err(error) = replica.subscribe(keeper_graph::ui::rows_unit(&domain)) {
                    tracing::warn!(%error, "the graph of a domain was not asked for");
                }
            }
        });
    if let Err(error) = asked {
        tracing::warn!(%error, "the graph's rows were not asked for");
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
            let mut bound: Vec<Arc<dyn Module>> = vec![Arc::new(files)];
            #[cfg(unix)]
            bound.push(Arc::new(map_over(
                &server,
                state,
                hq.as_ref().is_some_and(|hq| hq.removed()),
                &sources,
            )));
            #[cfg(not(unix))]
            drop(state);
            let domains = sources
                .into_iter()
                .map(|source| keeper_app_api::DomainVm {
                    server: server.clone(),
                    domain: source.database,
                })
                .collect();
            let (runtime, local) = Runtime::build(
                info(self.build.clone(), domains, self.reserved_actions.clone()),
                modules(keeper_runtime::app_module(), Some(bound), Vec::new()),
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

#[cfg(all(test, unix))]
mod tests {
    use keeper_ports::{Replica, ReplicaSpec, Source};
    use keeper_testkit::scripted::Scripted;

    use super::*;

    /// The map asks for the graph's rows by itself, and a removed device's asks for nothing.
    #[test]
    fn the_map_asks_for_the_rows_it_reads() {
        for removed in [false, true] {
            let dir = tempfile::tempdir().expect("dir");
            let replica = keeper_replica::SyncularReplica::open(ReplicaSpec {
                database: "tgdrive".to_owned(),
                path: dir.path().join("a.sqlite"),
                client_id: Some("dev1".to_owned()),
                link: None,
                units: Vec::new(),
                watch_presence: None,
            })
            .expect("opens");
            let replica = Arc::new(Scripted::new(Arc::new(replica)));
            let source = Source {
                database: "tgdrive".to_owned(),
                replica: Arc::clone(&replica) as Arc<dyn Replica>,
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            };
            let map = map_over("https://hq.example", dir.path().into(), removed, &[source]);
            assert_eq!(map.manifest().id, "graph");
            let rows = keeper_graph::ui::rows_unit("tgdrive");
            let asked = if removed { vec![] } else { vec![rows] };
            // Asked for beside the binding: at once, or a moment later.
            let begun = std::time::Instant::now();
            while replica.held().len() < asked.len() && begun.elapsed().as_secs() < 10 {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(replica.held(), asked, "removed: {removed}");
        }
    }
}
