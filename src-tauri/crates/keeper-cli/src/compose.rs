//! keeper-cli's composition (story 123.2, MA/AD-2): the explicit list of
//! modules this binary hosts — `app`, `link` (KD/AD-8), `graph`, `accounts`,
//! `jobs` and `files` (story 123.7) — built by keeper-runtime, whose start check runs
//! every time the binary starts. Every generated verb is reached through the
//! local dispatcher this hands out, by operation id.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use keeper_accounts::module::{AccountsConfig, AccountsModule};
use keeper_accounts::DomainVm as KeptDomain;
use keeper_accounts_api::DomainKind;
use keeper_app_api::DomainVm;
use keeper_files::module::{FilesBinding, FilesModule, TextAccess};
use keeper_graph::module::{DomainBinding, GraphConfig, GraphModule};
use keeper_graph_api::live::{Live, LivePart, LiveReads, LiveSaid};
use keeper_graph_api::SearchIndex;
use keeper_jobs::module::{JobsBinding, JobsModule};
use keeper_ports::Source;
use keeper_private::Door;
use keeper_runtime::{AppInfo, HomeProvider, LocalDispatcher, Runtime, StartError, WireDispatcher};
use keeper_runtime_api::{Module, WireHost};
use keeper_settings::live::parts;
use sha2::{Digest as _, Sha256};

mod catalogue_digests {
    include!(concat!(env!("OUT_DIR"), "/catalogue_digests.rs"));
}

/// SHA-256 (hex) of `bytes`.
#[cfg(test)]
pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Per-module SHA-256 (hex) digests of `catalogue/modules/<module>.json`,
/// embedded at build time (SR-20).
#[must_use]
pub fn module_digests() -> BTreeMap<String, String> {
    catalogue_digests::MODULE_DIGESTS
        .iter()
        .map(|&(module, hex)| (module.to_owned(), hex.to_owned()))
        .collect()
}

/// Deterministic structural fold of per-module digests into one SHA-256 hex
/// digest (`"<module>:<hex>\n"` lines in sorted module order), used for
/// wire-level `catalogue_digest` / `snapshot_digest` compatibility (XR-6).
#[must_use]
pub fn fold_module_digests(digests: &BTreeMap<String, String>) -> String {
    let mut hasher = Sha256::new();
    for (module, hex) in digests {
        hasher.update(module.as_bytes());
        hasher.update(b":");
        hasher.update(hex.as_bytes());
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

/// What the listener follows beside its modules, for what is so now; a verb that
/// runs once follows nothing.
#[derive(Default)]
struct Followed {
    /// The domains whose sync it says, opened as they are here.
    sync: Vec<FilesBinding>,
    /// The organisation's domain, whose settings hold where a drive has none.
    organisation: Option<Source>,
}

/// What is one person's alone and this binary does not follow: the tokens their
/// agents used (D-87), the logs their devices sent (D-94). It says so of the
/// person's own domain, by the view kept under this state, and of no other.
struct NotFollowed {
    state: std::path::PathBuf,
    why: &'static str,
    /// Whether a domain is theirs.
    own: fn(&KeptDomain) -> bool,
}

const NO_TOKENS: &str = "this program does not follow the conversations with agents";
const NO_LOGS: &str = "this program does not follow the logs of devices";

fn is_personal(domain: &KeptDomain) -> bool {
    domain.kind == DomainKind::Personal
}

impl LiveReads for NotFollowed {
    fn stands_in(&self, server: &str, domain: &str) -> bool {
        let kept = keeper_accounts::read_kept_view(&self.state, server);
        kept.is_ok_and(|view| {
            let mut domains = view.domains.iter();
            domains.any(|one| one.name == domain && (self.own)(one))
        })
    }

    fn now(&self, _: &str, _: &str) -> Result<LiveSaid, String> {
        Err(self.why.to_owned())
    }
}

/// The modules this binary lists, in order. The accounts module reads the
/// view kept under the graph's state for `server`; the jobs and files
/// modules act on the domains `jobs` and `files` opened (story 123.7);
/// `app.home` answers `home()`; the graph ranks with `search`, reads a
/// file's text through `files`, and says what is so now from what is `followed`,
/// `jobs` and the domains' settings (D-78).
#[allow(clippy::too_many_arguments)]
fn modules(
    config: GraphConfig,
    server: Option<&str>,
    home: HomeProvider,
    domains: Vec<DomainBinding>,
    jobs: Vec<JobsBinding>,
    files: FilesModule,
    search: Option<Arc<dyn SearchIndex>>,
    followed: Followed,
) -> Vec<Arc<dyn Module>> {
    let sources = opened(&domains);
    let mut beside = sources.clone();
    beside.extend(followed.organisation);
    let organisation = crate::home::organisation(&config.state, server, beside);
    let door = files.its_door().clone();
    let jobs = JobsModule::new(jobs).behind(&door);
    let not_followed = |module, title, why, own| LivePart {
        module,
        title,
        reads: Arc::new(NotFollowed {
            state: config.state.clone(),
            why,
            own,
        }),
    };
    let url = server.unwrap_or_default();
    // What each part says is read from the domains, for anybody else than the
    // person from the domains without what is marked private.
    let live = |sync, running, sources| Live {
        activity: vec![
            keeper_files::live::part(sync),
            not_followed("tokens", "Tokens", NO_TOKENS, is_personal),
            running,
            not_followed("logs", "Logs", NO_LOGS, KeptDomain::is_own),
        ],
        settings: parts(url, sources, Arc::clone(&organisation)),
    };
    let lesser = sources
        .iter()
        .map(|source| door.source(url, source))
        .collect();
    let sync_for_others = followed.sync.iter().map(|binding| {
        let (open, door) = (Arc::clone(&binding.open), door.clone());
        FilesBinding {
            server: binding.server.clone(),
            domain: binding.domain.clone(),
            open: Arc::new(move || open().map(|files| files.behind(&door))),
        }
    });
    let live_for_others = live(sync_for_others.collect(), jobs.live_for_others(), lesser);
    let live = live(followed.sync, jobs.live(), sources);
    let accounts = AccountsConfig {
        data_dir: config.state.clone(),
        server: server.map(str::to_owned),
    };
    let kept = config.state.clone();
    let programs = Arc::new(move |server: &str, domain: &str| {
        keeper_accounts::kept::takes_programs_now(&kept, server, domain)
    });
    vec![
        keeper_runtime::app_module_with_home(home),
        // `keeper-cli link resolve` (KD/AD-8): over the runtime's bound
        // domains, one per `--database`.
        keeper_runtime::link_module(),
        Arc::new(
            GraphModule::composed(config, domains, None, search, Some(files.texts()))
                .taking_programs(programs)
                .telling(live)
                .telling_others(live_for_others)
                .behind(door),
        ),
        Arc::new(AccountsModule::new(accounts)),
        Arc::new(jobs),
        Arc::new(files),
    ]
}

/// The files module over `files`, told which domains are the person's own by the
/// view kept under `state` (D-98).
fn files_module(
    state: &std::path::Path,
    files: Vec<FilesBinding>,
    door: Option<&Door>,
) -> FilesModule {
    let kept = state.to_path_buf();
    let files = FilesModule::new(files).owned_by(Arc::new(move |server, source| {
        keeper_accounts::own_now(&kept, server, source)
    }));
    behind(state, files, door)
}

/// `files` behind `door`, or behind one of its own that keeps what each text said
/// in `state`.
fn behind(state: &std::path::Path, files: FilesModule, door: Option<&Door>) -> FilesModule {
    let door = door.cloned();
    let door = door.unwrap_or_else(|| files.door(Some(&state.join(crate::shut::PRIVATE_DB))));
    files.behind(door)
}

/// The files module for `keeper-cli serve` (D-98, D-103): the person's own
/// domains read any live file; group domains named in `group_inbox_text` read
/// only live files below their inbox folder, always as outside content.
fn files_module_for_serve(
    state: &std::path::Path,
    serve_server: &str,
    files: Vec<FilesBinding>,
    group_inbox_text: BTreeSet<String>,
    door: Option<&Door>,
) -> FilesModule {
    if group_inbox_text.is_empty() {
        return files_module(state, files, door);
    }
    let kept = state.to_path_buf();
    let serve_server = serve_server.trim_end_matches('/').to_owned();
    let files = FilesModule::new(files).text_access(Arc::new(move |server, source| {
        if keeper_accounts::own_now(&kept, server, source) {
            return TextAccess::Own;
        }
        if server.trim_end_matches('/') == serve_server
            && group_inbox_text.contains(&source.database)
            && keeper_accounts::group_listable_now(&kept, server, &source.database).is_ok()
        {
            return TextAccess::GroupInboxOnly;
        }
        TextAccess::Refused
    }));
    behind(state, files, door)
}

/// What `app.version` and `app.domains` answer for this binary: `domains`
/// are the replicas the command line opened, one per `--database`.
fn info(domains: &[DomainBinding]) -> AppInfo {
    let digests = module_digests();
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        build: option_env!("KEEPER_BUILD_SHA").unwrap_or("dev").to_owned(),
        snapshot_digest: fold_module_digests(&digests),
        module_digests: digests,
        domains: domains
            .iter()
            .map(|d| DomainVm {
                server: d.server.clone(),
                domain: d.database.clone(),
            })
            .collect(),
        // keeper-cli has no palette of its own.
        reserved_actions: Vec::new(),
    }
}

/// Build the runtime over this binary's list. The start check covers what
/// each module adds to the interface too (story 124.1): keeper-cli carries
/// those contributions as `&'static` data and builds no view model of them.
/// `server`: the agents server the command line names (`--url`); `jobs` and
/// `files`: the domains opened for the jobs and files modules.
#[cfg(test)]
pub fn build(
    config: GraphConfig,
    server: Option<&str>,
    domains: Vec<DomainBinding>,
    jobs: Vec<JobsBinding>,
    files: Vec<FilesBinding>,
) -> Result<(Runtime, LocalDispatcher), StartError> {
    build_searching(config, server, domains, jobs, files, None, None)
}

/// [`build`], opting standalone one-shot CLI read verbs into synchronous queue
/// flushing before the process closes its replica and exits.
pub fn build_files_cli(
    config: GraphConfig,
    server: Option<&str>,
    domains: Vec<DomainBinding>,
    jobs: Vec<JobsBinding>,
    files: Vec<FilesBinding>,
    door: &Door,
) -> Result<(Runtime, LocalDispatcher), StartError> {
    let home = crate::home::provider(&config.state, server, opened(&domains));
    let files = files_module(&config.state, files, Some(door))
        .flush_on_read()
        .restrict_maintenance();
    Runtime::build(
        info(&domains),
        modules(
            config,
            server,
            home,
            domains,
            jobs,
            files,
            None,
            Followed::default(),
        ),
    )
}

/// [`build`], its graph module ranking with `search`, and its domains behind `door`
/// for whoever is not the person.
pub fn build_searching(
    config: GraphConfig,
    server: Option<&str>,
    domains: Vec<DomainBinding>,
    jobs: Vec<JobsBinding>,
    files: Vec<FilesBinding>,
    search: Option<Arc<dyn SearchIndex>>,
    door: Option<&Door>,
) -> Result<(Runtime, LocalDispatcher), StartError> {
    let home = crate::home::provider(&config.state, server, opened(&domains));
    let files = files_module(&config.state, files, door);
    Runtime::build(
        info(&domains),
        modules(
            config,
            server,
            home,
            domains,
            jobs,
            files,
            search,
            Followed::default(),
        ),
    )
}

/// The sources of `domains` that opened.
fn opened(domains: &[DomainBinding]) -> Vec<Source> {
    domains
        .iter()
        .filter_map(|domain| domain.source.as_ref().ok().cloned())
        .collect()
}

/// [`build`], for the listener, whose `home` may read a domain that is in no
/// other list (`serve --home`).
/// Only the standalone listener can opt in. Keep its local dispatcher private
/// and the ordinary CLI grammar unchanged.
#[allow(clippy::too_many_arguments)]
pub fn serve(
    config: GraphConfig,
    server: &str,
    home: HomeProvider,
    domains: Vec<DomainBinding>,
    jobs: Vec<JobsBinding>,
    files: Vec<FilesBinding>,
    host: Arc<dyn WireHost>,
    node_context: bool,
    search: Option<Arc<dyn SearchIndex>>,
    organisation: Option<Source>,
    group_inbox_text: BTreeSet<String>,
    door: &Door,
) -> Result<WireDispatcher, StartError> {
    let files = files_module_for_serve(&config.state, server, files, group_inbox_text, Some(door));
    let files = if node_context {
        files.with_node_context(keeper_notes::evidence::assemble)
    } else {
        files
    };
    let followed = Followed {
        sync: crate::files::bindings_here(&config.state, server, &opened(&domains)),
        organisation,
    };
    let (runtime, _) = Runtime::build(
        info(&domains),
        modules(
            config,
            Some(server),
            home,
            domains,
            jobs,
            files,
            search,
            followed,
        ),
    )?;
    let wire = runtime.wire_dispatcher(host);
    Ok(if node_context {
        wire.with_node_context()
    } else {
        wire
    })
}

/// The folded digest of the per-module snapshots this binary embeds: what a
/// listener of the same release says in its `hello` (SR-20, XR-6).
pub fn snapshot_digest() -> String {
    fold_module_digests(&module_digests())
}

/// Every operation this binary links, in module order: the in-process
/// verbs, and the verbs a thin client offers beside the listener's (XR-4).
/// Read from the very list [`build`] composes; nothing is opened.
pub fn linked() -> Vec<&'static keeper_runtime_api::OperationSpec> {
    let config = GraphConfig {
        state: std::path::PathBuf::new(),
        worker: None,
        macos_evidence: false,
        worker_sha256: None,
        ledger: None,
    };
    modules(
        config,
        None,
        Arc::new(|| None),
        Vec::new(),
        Vec::new(),
        FilesModule::new(Vec::new()),
        None,
        Followed::default(),
    )
    .iter()
    .flat_map(|module| module.manifest().operations.iter())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_runtime_api::{Effect, ErrorCode, OpError, OperationSpec};
    use serde_json::{json, Value};
    use std::path::{Path, PathBuf};

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    /// The real list with one domain whose replica could not be opened:
    /// the composition needs no server to start.
    fn composed() -> (Runtime, LocalDispatcher) {
        let (config, domains) = list_inputs();
        build(
            config,
            Some("https://hq.example"),
            domains,
            Vec::new(),
            Vec::new(),
        )
        .expect("keeper-cli's own list starts")
    }

    /// The real list's inputs: one domain whose replica could not be opened.
    fn list_inputs() -> (GraphConfig, Vec<DomainBinding>) {
        let config = GraphConfig {
            state: std::env::temp_dir().join(format!("keeper-cli-compose-{}", std::process::id())),
            worker: None,
            macos_evidence: false,
            worker_sha256: None,
            ledger: None,
        };
        let domains = vec![DomainBinding {
            server: "https://hq.example".into(),
            database: "work".into(),
            actor: "ana".into(),
            client: "dev1".into(),
            source: Err(OpError::new(
                ErrorCode::Refused,
                "unauthorised",
                "KEEPER_GRAPH_TOKEN is required",
            )),
        }];
        (config, domains)
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(future)
    }

    /// The per-module snapshots, as the catalogue of this build writes them
    /// (CR-5, CR-6), with the app's adapter modules keeper-cli does not link
    /// (SR-3; story 123.8): their contract crates' catalogues, read as
    /// dev-dependencies. The a2ui module's too (A2UI/AD-1): no composition
    /// lists it before E02. And the `wire` module's (KD/AD-18) and the `window`
    /// module's (story E05 S2): only `keeperd` composes them. And the
    /// `companion` module's (CO/AD-3), the `messages` module's (D-53) and the
    /// `calendar` module's (D-62): only `keeperd` and the desktop app compose
    /// them.
    fn module_snapshots(runtime: &Runtime) -> BTreeMap<String, String> {
        let root = repo_root();
        let digest = |path: &str| {
            let bytes = std::fs::read(root.join(path))
                .unwrap_or_else(|e| panic!("vectors file {path}: {e}"));
            sha256_hex(&bytes)
        };
        let mut specs = runtime.catalogue();
        // The default CLI composition omits the daemon's evidence operations.
        specs.extend(keeper_files_api::catalogue::EVIDENCE_OPERATIONS);
        specs.extend(keeper_sessions_api::catalogue::OPERATIONS);
        specs.extend(keeper_sessions_api::catalogue::AGENTS_OPERATIONS);
        specs.extend(keeper_sessions_api::catalogue::HQ_OPERATIONS);
        specs.extend(keeper_notes_api::catalogue::OPERATIONS);
        specs.extend(keeper_a2ui_api::catalogue::OPERATIONS);
        specs.extend(keeper_daemon_api::catalogue::OPERATIONS);
        specs.extend(keeper_daemon_api::window::WINDOW_OPERATIONS);
        specs.extend(keeper_companion_api::OPERATIONS);
        specs.extend(keeper_messages_api::OPERATIONS);
        specs.extend(keeper_calendar_api::OPERATIONS);
        specs.extend(keeper_rooms_api::OPERATIONS);
        specs.sort_by_key(|spec| spec.id);

        let mut by_module: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for spec in specs {
            let (module, _) = spec
                .id
                .split_once('.')
                .unwrap_or_else(|| panic!("operation id without module prefix: {}", spec.id));
            by_module
                .entry(module.to_owned())
                .or_default()
                .push(keeper_runtime_api::snapshot_entry(spec, &digest));
        }

        by_module
            .into_iter()
            .map(|(module, operations)| {
                let document = json!({
                    "about": "Generated by keeper-cli's `the_module_snapshots_are_the_catalogue`. \
                              Regenerate with KEEPER_WRITE_CATALOGUE=1.",
                    "module": module,
                    "operations": operations,
                });
                let mut text = serde_json::to_string_pretty(&document).expect("json");
                text.push('\n');
                (module, text)
            })
            .collect()
    }

    /// D-87, D-94, INV-1: of tokens and logs this binary knows nothing, and it
    /// says so of the person's own domain alone.
    #[test]
    fn what_is_one_person_s_is_not_known_here_and_named_in_no_group_s_domain() {
        use crate::home::tests::{keep, URL};
        let state = tempfile::tempdir().expect("a state");
        let kinds = [
            ("alpha", "Alpha", DomainKind::Personal),
            ("beta", "Beta", DomainKind::Group),
            ("home", "Home", DomainKind::General),
        ];
        let part = |why, own| NotFollowed {
            state: state.path().to_path_buf(),
            why,
            own,
        };
        let (tokens, logs) = (
            part(NO_TOKENS, is_personal),
            part(NO_LOGS, KeptDomain::is_own),
        );
        let of = |part: &NotFollowed| {
            ["alpha", "beta", "home", "gone"].map(|domain| part.stands_in(URL, domain))
        };
        assert_eq!(of(&tokens), [false; 4], "no list was kept yet");
        keep(state.path(), &kinds);
        assert_eq!(of(&tokens), [true, false, false, false]);
        assert_eq!(of(&logs), [false; 4], "who is in it is not known (D-86)");
        for (part, says) in [
            (tokens, "does not follow the conversations"),
            (logs, "does not follow the logs"),
        ] {
            let said = part.now(URL, "alpha").expect_err("not known");
            assert!(said.contains(says), "{said}");
        }
    }

    /// Each composition root builds its real list under its targets' cfgs
    /// (this binary: Linux and macOS).
    #[test]
    fn the_real_list_starts() {
        let (runtime, _) = composed();
        let modules = runtime.modules();
        assert_eq!(
            modules,
            vec![
                ("accounts".to_owned(), keeper_app_api::ModuleState::Ready),
                ("app".to_owned(), keeper_app_api::ModuleState::Ready),
                ("files".to_owned(), keeper_app_api::ModuleState::Ready),
                ("graph".to_owned(), keeper_app_api::ModuleState::Ready),
                ("jobs".to_owned(), keeper_app_api::ModuleState::Ready),
                ("link".to_owned(), keeper_app_api::ModuleState::Ready),
            ]
        );
    }

    /// AC1: through the dispatcher, `app.modules` lists `app`, `link`,
    /// `graph`, `accounts`, `jobs` and `files` ready; the catalogue holds the
    /// 1 `link`, 6 `app`, 33 `graph`, 1 `accounts`, 4 `jobs` and 21 `files`
    /// operations (66) with every field; the eight `decide` operations are `decide`; the snapshot carries
    /// the epic's wire rules.
    #[test]
    fn the_dispatcher_answers_the_catalogue() {
        let (runtime, dispatcher) = composed();
        let modules = block_on(dispatcher.call("app.modules", json!({}))).expect("app.modules");
        assert_eq!(
            modules,
            json!({"modules": [
                {"id": "accounts", "state": "ready"},
                {"id": "app", "state": "ready"},
                {"id": "files", "state": "ready"},
                {"id": "graph", "state": "ready"},
                {"id": "jobs", "state": "ready"},
                {"id": "link", "state": "ready"},
            ]})
        );
        let version = block_on(dispatcher.call("app.version", json!({}))).expect("app.version");
        let mut disk_digests = BTreeMap::new();
        for entry in std::fs::read_dir(repo_root().join("catalogue/modules")).expect("modules dir")
        {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                let module = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .expect("utf8 module name")
                    .to_owned();
                let bytes = std::fs::read(&path).expect("module snapshot");
                disk_digests.insert(module, sha256_hex(&bytes));
            }
        }
        assert_eq!(version["module_digests"], json!(disk_digests));
        assert_eq!(
            version["snapshot_digest"],
            json!(fold_module_digests(&disk_digests))
        );
        let domains = block_on(dispatcher.call("app.domains", json!({}))).expect("app.domains");
        assert_eq!(
            domains,
            json!({"domains": [{"server": "https://hq.example", "domain": "work"}]})
        );
        // KD/AD-8: a link to the opened domain resolves with its server.
        let link = block_on(dispatcher.call(
            "link.resolve",
            json!({"link": keeper_link_api::node_link("work", "01JFX")}),
        ))
        .expect("link.resolve");
        assert_eq!(
            link,
            json!({"kind": "node", "server": "https://hq.example", "domain": "work", "node": "01JFX"})
        );
        assert_eq!(dispatcher.dispatches(), 4);

        let catalogue = runtime.catalogue();
        let ids: Vec<&str> = catalogue.iter().map(|s| s.id).collect();
        let app: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|i| i.starts_with("app."))
            .collect();
        let graph: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|i| i.starts_with("graph."))
            .collect();
        assert_eq!(
            app,
            [
                "app.capabilities",
                "app.domains",
                "app.health",
                "app.home",
                "app.modules",
                "app.safe_to_close",
                "app.version"
            ]
        );
        assert_eq!(graph.len(), 38, "{graph:?}");
        // 123.7-AC2 (accounts): one read, addressing a domain at `/target`,
        // with no proposal form and no wire rule of its own.
        let accounts: Vec<&OperationSpec> = catalogue
            .iter()
            .copied()
            .filter(|s| s.module() == "accounts")
            .collect();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].id, "accounts.domains");
        assert_eq!(accounts[0].effect, Effect::Read);
        assert_eq!(accounts[0].proposal, keeper_runtime_api::ProposalForm::None);
        assert!(accounts[0].wire_forbid.is_empty() && accounts[0].wire_gate.is_none());
        // 123.7-AC2 (jobs): two reads and two writes, each addressing a
        // domain at `/target`, none with a proposal form or a wire rule.
        let mut jobs: Vec<(&str, Effect)> = catalogue
            .iter()
            .filter(|s| s.module() == "jobs")
            .map(|s| {
                assert_eq!(
                    s.proposal,
                    keeper_runtime_api::ProposalForm::None,
                    "{}",
                    s.id
                );
                assert!(
                    s.wire_forbid.is_empty() && s.wire_fix.is_empty(),
                    "{}",
                    s.id
                );
                assert!(s.wire_gate.is_none() && s.to_proposal.is_none(), "{}", s.id);
                (s.id, s.effect)
            })
            .collect();
        jobs.sort_unstable_by_key(|(id, _)| *id);
        assert_eq!(
            jobs,
            [
                ("jobs.cancel", Effect::Write),
                ("jobs.ls", Effect::Read),
                ("jobs.show", Effect::Read),
                ("jobs.submit", Effect::Write),
            ]
        );
        // 123.7-AC2 (files): reads, writes, one secret and five decisions,
        // each addressing a domain at `/target`. `files.put`, `files.move`
        // and `files.delete` are proposed through `files.propose` (`Itself`,
        // addressed to the device's person for a week); a wire caller may
        // not name `files.get`'s copy, nor a device path or a proposal's
        // reviewers and expiry. `files.hand_in` is itself a proposal (D-80), and
        // only `files.put` has a gate: over a file in `inbox` it is one too.
        use keeper_runtime_api::{Fixed, ProposalForm};
        type Row<'a> = (&'a str, Effect, ProposalForm, &'a [&'a str]);
        let mut files: Vec<Row<'_>> = catalogue
            .iter()
            .filter(|s| s.module() == "files")
            .map(|s| {
                assert_eq!(s.wire_gate.is_some(), s.id == "files.put", "{}", s.id);
                (s.id, s.effect, s.proposal, s.wire_forbid)
            })
            .collect();
        files.sort_unstable_by_key(|(id, ..)| *id);
        let none: &[&str] = &[];
        let put_forbid: &[&str] = &[
            "/file",
            "/propose",
            "/reviewers",
            "/reviewers_role",
            "/expires_at_ms",
            "/change_set",
        ];
        let propose_forbid: &[&str] = &[
            "/file",
            "/reviewers",
            "/reviewers_role",
            "/expires_at_ms",
            "/change_set",
        ];
        let change_forbid: &[&str] = &[
            "/propose",
            "/reviewers",
            "/reviewers_role",
            "/expires_at_ms",
            "/change_set",
        ];
        assert_eq!(
            files,
            [
                (
                    "files.acknowledge",
                    Effect::Decide,
                    ProposalForm::None,
                    none
                ),
                ("files.compare", Effect::Read, ProposalForm::None, none),
                (
                    "files.context_check",
                    Effect::Read,
                    ProposalForm::None,
                    none
                ),
                ("files.context_read", Effect::Read, ProposalForm::None, none),
                ("files.copy", Effect::Write, ProposalForm::None, none),
                ("files.decide", Effect::Decide, ProposalForm::None, none),
                (
                    "files.delete",
                    Effect::Write,
                    ProposalForm::Via("files.propose"),
                    change_forbid
                ),
                ("files.drives", Effect::Read, ProposalForm::None, none),
                ("files.get", Effect::Read, ProposalForm::None, &["/out"][..]),
                (
                    "files.hand_in",
                    Effect::Write,
                    ProposalForm::Itself,
                    &["/reviewers", "/expires_at_ms"]
                ),
                ("files.history", Effect::Read, ProposalForm::None, none),
                (
                    "files.live_checkpoint",
                    Effect::Decide,
                    ProposalForm::None,
                    none
                ),
                ("files.live_edit", Effect::Decide, ProposalForm::None, none),
                ("files.live_follow", Effect::Read, ProposalForm::None, none),
                ("files.live_join", Effect::Decide, ProposalForm::None, none),
                ("files.live_leave", Effect::Decide, ProposalForm::None, none),
                (
                    "files.live_presence",
                    Effect::Decide,
                    ProposalForm::None,
                    none
                ),
                ("files.live_redo", Effect::Decide, ProposalForm::None, none),
                ("files.live_undo", Effect::Decide, ProposalForm::None, none),
                ("files.ls", Effect::Read, ProposalForm::None, none),
                (
                    "files.memory_inspect",
                    Effect::Secret,
                    ProposalForm::None,
                    none
                ),
                (
                    "files.memory_review",
                    Effect::Decide,
                    ProposalForm::None,
                    none
                ),
                ("files.mkdir", Effect::Write, ProposalForm::None, none),
                (
                    "files.move",
                    Effect::Write,
                    ProposalForm::Via("files.propose"),
                    change_forbid
                ),
                ("files.old_versions", Effect::Read, ProposalForm::None, none),
                (
                    "files.preview_reversal",
                    Effect::Read,
                    ProposalForm::None,
                    none
                ),
                ("files.proposal", Effect::Read, ProposalForm::None, none),
                ("files.proposals", Effect::Read, ProposalForm::None, none),
                (
                    "files.propose",
                    Effect::Write,
                    ProposalForm::Itself,
                    propose_forbid
                ),
                (
                    "files.put",
                    Effect::Write,
                    ProposalForm::Via("files.propose"),
                    put_forbid
                ),
                ("files.restore", Effect::Write, ProposalForm::None, none),
                ("files.reverse", Effect::Decide, ProposalForm::None, none),
                (
                    "files.start_removal",
                    Effect::Decide,
                    ProposalForm::None,
                    none
                ),
                ("files.text", Effect::Read, ProposalForm::None, none),
                ("files.unreviewed", Effect::Read, ProposalForm::None, none),
                ("files.versions", Effect::Read, ProposalForm::None, none),
            ]
        );
        for id in ["files.propose", "files.hand_in"] {
            let itself = catalogue.iter().find(|s| s.id == id).expect(id);
            assert_eq!(
                itself.wire_fix,
                [
                    ("/reviewers", Fixed::DeviceActor),
                    ("/expires_at_ms", Fixed::ExpiresIn(604_800_000)),
                ]
            );
        }
        assert_eq!(ids.len(), 87);
        for spec in &catalogue {
            assert!(!spec.summary.is_empty(), "{}: summary", spec.id);
            assert!(
                (spec.input)().as_value().is_object(),
                "{}: input schema",
                spec.id
            );
            assert!(
                (spec.output)().as_value().is_object(),
                "{}: output schema",
                spec.id
            );
            assert!(!spec.cli.words.is_empty(), "{}: cli", spec.id);
            match spec.module() {
                "app" | "link" => assert_eq!(spec.scope, keeper_runtime_api::Scope::App),
                _ => assert_eq!(spec.scope, keeper_runtime_api::Scope::Domain("/target")),
            }
        }
        let mut decide: Vec<&str> = catalogue
            .iter()
            .filter(|s| s.effect == Effect::Decide)
            .map(|s| s.id)
            .collect();
        decide.sort_unstable();
        assert_eq!(
            decide,
            [
                "files.acknowledge",
                "files.decide",
                "files.live_checkpoint",
                "files.live_edit",
                "files.live_join",
                "files.live_leave",
                "files.live_presence",
                "files.live_redo",
                "files.live_undo",
                "files.memory_review",
                "files.reverse",
                "files.start_removal",
                "graph.acknowledge",
                "graph.decide",
                "graph.discard",
                "graph.export",
                "graph.reverse"
            ]
        );

        let snapshots = module_snapshots(&runtime);
        let all_ops: Vec<Value> = snapshots
            .values()
            .flat_map(|text| {
                let doc: Value = serde_json::from_str(text).expect("module snapshot json");
                doc["operations"]
                    .as_array()
                    .expect("operations array")
                    .clone()
            })
            .collect();
        let entry = |id: &str| {
            all_ops
                .iter()
                .find(|op| op["id"] == id)
                .cloned()
                .unwrap_or_else(|| panic!("{id} in the snapshot"))
        };
        let apply = entry("graph.apply");
        assert_eq!(apply["effect"], "write");
        assert_eq!(apply["proposal"], json!({"via": "graph.propose"}));
        assert_eq!(
            apply["wire_forbid"],
            json!(["/approval_id", "/event_time_ms"])
        );
        assert_eq!(apply["to_proposal"], true);
        assert_eq!(apply["wire_gate"], true);
        let propose = entry("graph.propose");
        assert_eq!(propose["proposal"], "itself");
        assert_eq!(
            propose["wire_forbid"],
            json!([
                "/reviewers",
                "/base_revision",
                "/expires_at_ms",
                "/proposal_id",
                "/change/approval_id",
                "/change/event_time_ms"
            ])
        );
        assert_eq!(
            propose["wire_fix"],
            json!([
                {"pointer": "/reviewers", "fixed": "device_actor"},
                {"pointer": "/base_revision", "fixed": "null"},
                {"pointer": "/expires_at_ms", "fixed": {"expires_in_ms": 604_800_000_u64}},
                {"pointer": "/proposal_id", "fixed": "fresh_ulid"},
            ])
        );
        assert_eq!(propose["wire_gate"], true);
        let enqueue = entry("graph.enqueue");
        assert_eq!(enqueue["proposal"], "none");
        assert_eq!(enqueue["wire_forbid"], apply["wire_forbid"]);
        assert_eq!(enqueue["wire_gate"], true);
        for id in ["graph.resume", "graph.sync"] {
            let op = entry(id);
            assert_eq!(op["effect"], "write", "{id}");
            assert_eq!(op["wire_forbid"], json!([]), "{id}");
            assert_eq!(op["wire_gate"], false, "{id}");
        }
        for id in [
            "graph.decide",
            "graph.acknowledge",
            "graph.reverse",
            "graph.discard",
            "graph.export",
        ] {
            let op = entry(id);
            assert_eq!(op["effect"], "decide", "{id}");
            assert_eq!(op["wire_forbid"], json!([]), "{id}");
        }
        assert_eq!(
            entry("graph.inspect")["input_enums"]["/entity"],
            json!(["node", "edge", "content"])
        );
    }

    /// `catalogue/modules/<module>.json` are this build's catalogue, byte for
    /// byte (pinned like `docs/settings-keys.md`). `KEEPER_WRITE_CATALOGUE=1`
    /// rewrites them and removes any stale module file.
    #[test]
    fn the_module_snapshots_are_the_catalogue() {
        let (runtime, _) = composed();
        let generated = module_snapshots(&runtime);
        let dir = repo_root().join("catalogue/modules");
        assert!(
            !repo_root().join("catalogue/snapshot.json").exists(),
            "legacy catalogue/snapshot.json must stay retired"
        );
        if std::env::var_os("KEEPER_WRITE_CATALOGUE").is_some() {
            std::fs::create_dir_all(&dir).expect("create catalogue/modules");
            for (module, text) in &generated {
                std::fs::write(dir.join(format!("{module}.json")), text)
                    .expect("write module snapshot");
            }
            for entry in std::fs::read_dir(&dir).expect("read catalogue/modules") {
                let path = entry.expect("dir entry").path();
                let keep = path.extension().and_then(|e| e.to_str()) == Some("json")
                    && path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|stem| generated.contains_key(stem));
                if !keep {
                    std::fs::remove_file(&path).expect("remove stale module snapshot");
                }
            }
        }
        let mut on_disk = BTreeSet::new();
        for entry in std::fs::read_dir(&dir).expect("catalogue/modules") {
            let path = entry.expect("dir entry").path();
            assert_eq!(
                path.extension().and_then(|e| e.to_str()),
                Some("json"),
                "unexpected non-json file in catalogue/modules: {}",
                path.display()
            );
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .expect("utf8 module filename")
                .to_owned();
            on_disk.insert(stem);
        }
        let expected_modules: BTreeSet<String> = generated.keys().cloned().collect();
        assert_eq!(
            on_disk, expected_modules,
            "catalogue/modules/ files differ from composed modules: rerun this test with KEEPER_WRITE_CATALOGUE=1"
        );
        for (module, expected) in &generated {
            let path = dir.join(format!("{module}.json"));
            let committed = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            assert!(
                committed == *expected,
                "catalogue/modules/{module}.json is stale: rerun this test with KEEPER_WRITE_CATALOGUE=1"
            );
        }
    }

    /// The registry snapshot, as this composition builds it (story 124.1,
    /// SR-20): every listed module with its `-api` crate's `catalogue`
    /// feature on.
    fn registry_snapshot(runtime: &Runtime) -> String {
        let mut text = serde_json::to_string_pretty(&runtime.shell_registry()).expect("json");
        text.push('\n');
        text
    }

    /// 124.1-AC3, E03-REQ-04: `catalogue/shell-registry.json` is what the
    /// desktop app's composition adds to the interface, byte for byte: this
    /// binary's list plus the `a2ui` module over a store in a temporary
    /// directory, which only the desktop shell links (A2UI/AD-1; here a
    /// dev-dependency, so the normal tree stays A2UI-free). The snapshot is
    /// the desktop app's interface; a phone's lacks the `a2ui` kind. A
    /// declaration changed without regenerating fails here.
    /// `KEEPER_WRITE_CATALOGUE=1` rewrites it.
    #[test]
    fn the_registry_snapshot_is_the_composition() {
        let (config, domains) = list_inputs();
        let dir = tempfile::tempdir().expect("a2ui dir");
        let store = keeper_a2ui::Store::open_local(dir.path(), Arc::new(keeper_a2ui::SystemClock))
            .expect("the a2ui store opens");
        let app = info(&domains);
        let mut listed = modules(
            config,
            Some("https://hq.example"),
            Arc::new(|| None),
            domains,
            Vec::new(),
            FilesModule::new(Vec::new()),
            None,
            Followed::default(),
        );
        listed.push(Arc::new(keeper_a2ui::A2uiModule::new(Arc::new(store))));
        let runtime = Runtime::build(app, listed)
            .map(|(runtime, _)| runtime)
            .expect("keeper-cli's list and the a2ui module start");
        let generated = registry_snapshot(&runtime);
        let path = repo_root().join("catalogue/shell-registry.json");
        if std::env::var_os("KEEPER_WRITE_CATALOGUE").is_some() {
            std::fs::write(&path, &generated).expect("write the registry snapshot");
        }
        let committed = std::fs::read_to_string(&path).expect("catalogue/shell-registry.json");
        assert!(
            committed == generated,
            "catalogue/shell-registry.json is stale: rerun this test with KEEPER_WRITE_CATALOGUE=1"
        );
        // The app's fourteen views and the graph module's River view
        // (E02-REQ-48), placed after Graph by the app's `view_order`; the
        // one panel kind no `app` declaration holds is `a2ui`'s.
        let registry = runtime.shell_registry();
        assert_eq!(registry.views.len(), 15);
        let ids: Vec<&str> = registry.views.iter().map(|view| view.id.as_str()).collect();
        let graph_at = ids.iter().position(|id| *id == "graph").expect("Graph");
        assert_eq!(ids.get(graph_at + 1), Some(&"journey"));
        for view in &registry.views {
            if view.id == "journey" {
                assert_eq!(
                    (view.module.as_str(), view.component.as_deref()),
                    ("graph", Some("journey"))
                );
                // E02-REQ-48, KD/AD-6: the one view that runs in the Web UI.
                assert!(view.web);
            } else {
                assert_eq!(view.module, "app", "{}", view.id);
                assert!(!view.web, "{}", view.id);
            }
        }
        assert!(committed.contains("\"web\": true"));
        assert!(committed.contains("\"web\": false"));
        let a2ui: Vec<&str> = registry
            .panel_kinds
            .iter()
            .filter(|kind| kind.module == "a2ui")
            .map(|kind| kind.id.as_str())
            .collect();
        assert_eq!(a2ui, ["a2ui"]);
        // graph-modules E03-REQ-01: a node's four slots are the app's.
        for place in ["view", "create", "settings", "open"] {
            let id = format!("node/{place}/v1");
            let slot = registry.slots.iter().find(|slot| slot.id == id);
            assert_eq!(slot.map(|slot| slot.module.as_str()), Some("app"), "{id}");
        }
        // all-in-river E01-REQ-10: app and graph contribute navigation actions for
        // every view not already in `keeper_core::palette`.
        let action_ids: Vec<&str> = runtime.actions().iter().map(|a| a.id).collect();
        assert_eq!(
            action_ids,
            [
                // The two of saved panels (D-125).
                keeper_a2ui::SAVE_STATE_ACTION,
                keeper_a2ui::SAVED_STATES_ACTION,
                "open-home",
                "open-agents",
                "open-sync",
                "open-files",
                "open-notes",
                "open-keeperbook",
                "open-graph",
                "open-settings",
                "open-river",
            ]
        );
    }

    /// A module that fills a slot its required host does not declare.
    struct Misfiller;

    static MISFILLER_REQUIRES: &[keeper_runtime_api::Requirement] =
        &[keeper_runtime_api::Requirement {
            module: "app",
            optional: false,
        }];
    static MISFILLER_CONTRIBUTIONS: keeper_runtime_api::Contributions =
        keeper_runtime_api::Contributions {
            fills: &[keeper_runtime_api::SlotFill {
                id: "misfiller-row",
                slot: "app/sidebar/v1",
                component: "misfiller-row",
                condition: keeper_runtime_api::Condition::ALWAYS,
            }],
            ..keeper_runtime_api::Contributions::NONE
        };

    impl Module for Misfiller {
        fn manifest(&self) -> keeper_runtime_api::Manifest {
            keeper_runtime_api::Manifest {
                id: "misfiller",
                requires: MISFILLER_REQUIRES,
                operations: &[],
                contributions: &MISFILLER_CONTRIBUTIONS,
            }
        }

        fn bind(&self, _: &mut keeper_runtime_api::Bindings) {}
    }

    /// 124.1-AC7: keeper-cli's own list plus a module whose fill names a
    /// slot `app` (required) does not declare refuses to start, naming the
    /// module, the fill and the slot.
    #[test]
    fn a_fill_of_an_undeclared_slot_refuses_keeper_cli_s_start() {
        let (config, domains) = list_inputs();
        let info = info(&domains);
        let mut list = modules(
            config,
            None,
            Arc::new(|| None),
            domains,
            Vec::new(),
            FilesModule::new(Vec::new()),
            None,
            Followed::default(),
        );
        list.push(Arc::new(Misfiller));
        let Err(error) = Runtime::build(info, list) else {
            panic!("a misdeclared fill must refuse the start");
        };
        assert_eq!(
            error,
            StartError::UndeclaredSlot {
                module: "misfiller".to_owned(),
                fill: "misfiller-row".to_owned(),
                slot: "app/sidebar/v1".to_owned(),
            }
        );
        assert_eq!(error.code(), "undeclared_slot");
    }
}
